// A Home Assistant MCP server with two tools: one for the WebSocket API and
// one for the REST API. Clients that run code (code mode) filter and combine
// the answers themselves, so the tools stay raw and point to the docs.
import process from "node:process";
import { Server } from "@modelcontextprotocol/sdk/server/index.js";
import { StdioServerTransport } from "@modelcontextprotocol/sdk/server/stdio.js";
import {
  type CallToolRequest,
  CallToolRequestSchema,
  ListToolsRequestSchema,
} from "@modelcontextprotocol/sdk/types.js";

const REQUEST_TIMEOUT_MS = 60_000;

type Json = unknown;
type JsonObject = Record<string, Json>;

interface Message {
  id?: number;
  type: string;
  success?: boolean;
  result?: Json;
  error?: { code: string; message: string };
}

function settings(): { url: string; token: string } {
  const url = process.env.HOMEASSISTANT_URL;
  const token = process.env.HOMEASSISTANT_TOKEN || process.env.SUPERVISOR_TOKEN;
  if (!url) throw new Error("HOMEASSISTANT_URL is not set");
  if (!token) {
    throw new Error("HOMEASSISTANT_TOKEN (or SUPERVISOR_TOKEN) is not set");
  }
  return { url: url.replace(/\/+$/, ""), token };
}

// One WebSocket, opened on first use and again after it drops.
class WebSocketClient {
  private socket: Promise<WebSocket> | null = null;
  private nextId = 1;
  private pending = new Map<number, (message: Message | Error) => void>();

  constructor(private url: string, private token: string) {}

  private connect(): Promise<WebSocket> {
    this.socket ??= new Promise((resolve, reject) => {
      const ws = new WebSocket(
        this.url.replace(/^http/, "ws") + "/api/websocket",
      );
      const fail = (reason: string) => {
        clearTimeout(timer);
        this.socket = null;
        const error = new Error(reason);
        reject(error);
        for (const settle of this.pending.values()) settle(error);
        this.pending.clear();
        ws.close();
      };
      const timer = setTimeout(
        () => fail("Home Assistant didn't authenticate in time"),
        REQUEST_TIMEOUT_MS,
      );
      ws.onerror = () => fail("Home Assistant WebSocket error");
      ws.onclose = () => fail("Home Assistant closed the WebSocket");
      ws.onmessage = (event) => {
        const message = JSON.parse(String(event.data)) as Message;
        switch (message.type) {
          case "auth_required":
            ws.send(JSON.stringify({ type: "auth", access_token: this.token }));
            break;
          case "auth_ok":
            clearTimeout(timer);
            resolve(ws);
            break;
          case "auth_invalid":
            fail("Home Assistant rejected the token");
            break;
          default:
            if (message.id !== undefined) {
              this.pending.get(message.id)?.(message);
              this.pending.delete(message.id);
            }
        }
      };
    });
    return this.socket;
  }

  async command(type: string, params: JsonObject): Promise<Json> {
    const ws = await this.connect();
    const id = this.nextId++;
    const message = await new Promise<Message>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error(`${type} timed out`));
      }, REQUEST_TIMEOUT_MS);
      this.pending.set(id, (message) => {
        clearTimeout(timer);
        message instanceof Error ? reject(message) : resolve(message);
      });
      ws.send(JSON.stringify({ ...params, id, type }));
    });
    if (message.type === "pong") return "pong";
    if (!message.success) {
      throw new Error(
        message.error
          ? `${message.error.code}: ${message.error.message}`
          : `${type} failed`,
      );
    }
    return message.result ?? null;
  }

  close() {
    this.socket?.then((ws) => ws.close(), () => {});
    this.socket = null;
  }
}

async function restRequest(
  url: string,
  token: string,
  method: string,
  path: string,
  body?: Json,
): Promise<Json> {
  const response = await fetch(
    `${url}/api/${path.replace(/^\/*(api\/+)?/, "")}`,
    {
      method,
      headers: {
        Authorization: `Bearer ${token}`,
        "Content-Type": "application/json",
      },
      body: body === undefined || method === "GET"
        ? undefined
        : JSON.stringify(body),
    },
  );
  const text = await response.text();
  if (!response.ok) {
    throw new Error(`HTTP ${response.status} ${response.statusText}: ${text}`);
  }
  try {
    return JSON.parse(text);
  } catch {
    return text;
  }
}

const frontendData =
  "https://github.com/home-assistant/frontend/tree/dev/src/data";

const tools = [
  {
    name: "websocket_command",
    description:
      "Send a command to the Home Assistant WebSocket API and return its result. " +
      "`command` is the message type, `params` the other fields (not id or type). " +
      "Protocol and core commands (get_states, call_service, get_services, get_config, ...): " +
      "https://developers.home-assistant.io/docs/api/websocket. " +
      "Most other commands (config/entity_registry/*, config/device_registry/*, " +
      "config/area_registry/*, trace/*, recorder/*, logbook/*, energy/*, input_*/*, " +
      "config_entries/*, lovelace/*, ...) are undocumented; the frontend's typed calls " +
      `are the best reference: ${frontendData}. ` +
      "Each is defined in Home Assistant core with @websocket_api.websocket_command: " +
      "https://github.com/home-assistant/core/tree/dev/homeassistant/components. " +
      "Subscriptions (subscribe_*) return only their first answer.",
    inputSchema: {
      type: "object",
      properties: {
        command: {
          type: "string",
          description:
            "The message type, for example config/entity_registry/list",
        },
        params: {
          type: "object",
          description: "The other fields of the message",
          additionalProperties: true,
        },
      },
      required: ["command"],
      additionalProperties: false,
    },
  },
  {
    name: "rest_request",
    description:
      "Call the Home Assistant REST API and return the response: JSON, or text when it isn't JSON. " +
      "`path` is relative to /api/ and may include a query string. " +
      "Endpoints (states, services, history/period, logbook, template, error_log, ...): " +
      "https://developers.home-assistant.io/docs/api/rest. " +
      "The UI's config endpoints (config/automation/config/{id}, config/script/config/{id}, " +
      "config/scene/config/{id}, config/config_entries/flow, config/config_entries/options/flow, ...) " +
      `aren't documented there; see the frontend: ${frontendData}. ` +
      "Saving an automation or script config replaces it: send the whole config.",
    inputSchema: {
      type: "object",
      properties: {
        method: { type: "string", enum: ["GET", "POST", "DELETE"] },
        path: {
          type: "string",
          description:
            "Relative to /api/, for example config/automation/config/1679594254527",
        },
        body: { description: "JSON body for POST" },
      },
      required: ["method", "path"],
      additionalProperties: false,
    },
  },
];

let client: WebSocketClient | null = null;

async function callTool(name: string, args: JsonObject): Promise<Json> {
  const { url, token } = settings();
  switch (name) {
    case "websocket_command": {
      if (typeof args.command !== "string") {
        throw new Error("command must be a string");
      }
      const params = args.params ?? {};
      if (
        typeof params !== "object" || Array.isArray(params) || params === null
      ) {
        throw new Error("params must be an object");
      }
      client ??= new WebSocketClient(url, token);
      return await client.command(args.command, params as JsonObject);
    }
    case "rest_request": {
      if (!["GET", "POST", "DELETE"].includes(String(args.method))) {
        throw new Error("method must be GET, POST or DELETE");
      }
      if (typeof args.path !== "string") {
        throw new Error("path must be a string");
      }
      return await restRequest(
        url,
        token,
        String(args.method),
        args.path,
        args.body,
      );
    }
    default:
      throw new Error(`Unknown tool: ${name}`);
  }
}

const server = new Server(
  { name: "home-assistant", version: "0.2.0" },
  { capabilities: { tools: {} } },
);
server.setRequestHandler(ListToolsRequestSchema, () => ({ tools }));
server.setRequestHandler(
  CallToolRequestSchema,
  async ({ params }: CallToolRequest) => {
    try {
      const result = await callTool(params.name, params.arguments ?? {});
      const text = typeof result === "string"
        ? result
        : JSON.stringify(result, null, 2);
      return { content: [{ type: "text", text }] };
    } catch (error) {
      const text = error instanceof Error ? error.message : String(error);
      return { isError: true, content: [{ type: "text", text }] };
    }
  },
);
server.onclose = () => client?.close();

process.stdin.once("end", () => void server.close());
await server.connect(new StdioServerTransport());
