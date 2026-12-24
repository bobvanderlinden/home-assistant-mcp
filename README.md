# Home Assistant MCP server

An MCP server (stdio) for Home Assistant with two tools:

- `websocket_command`: send a command to the
  [WebSocket API](https://developers.home-assistant.io/docs/api/websocket) and
  get its result.
- `rest_request`: call the
  [REST API](https://developers.home-assistant.io/docs/api/rest), with paths
  relative to `/api/`.

Together they reach everything the Home Assistant UI can do: states and
services, the entity, device and area registries, automations and scripts,
traces, history, statistics, config flows, helpers, energy. There are no tools
per feature: the server is meant for agents that run code (code mode), which
filter and combine the answers themselves. The tool descriptions point to the
documentation and to the frontend's typed calls
([`src/data`](https://github.com/home-assistant/frontend/tree/dev/src/data)),
the best reference for the undocumented commands.

Errors from Home Assistant come back as tool errors with Home Assistant's
message.

## Run

It runs on Deno 2 and reads `HOMEASSISTANT_URL` (for example
`http://homeassistant.local:8123`) and `HOMEASSISTANT_TOKEN` (a long-lived
access token, Profile → Security) from the environment. In an add-on,
`SUPERVISOR_TOKEN` works too.

```json
{
  "mcpServers": {
    "home-assistant": {
      "command": "deno",
      "args": [
        "run",
        "--config=/path/to/home-assistant-mcp/deno.json",
        "--allow-env=HOMEASSISTANT_URL,HOMEASSISTANT_TOKEN,SUPERVISOR_TOKEN",
        "--allow-net",
        "/path/to/home-assistant-mcp/server.ts"
      ]
    }
  }
}
```

Or with Claude Code:

```sh
claude mcp add --transport stdio home-assistant -- \
  deno run --config="$PWD/deno.json" \
  --allow-env=HOMEASSISTANT_URL,HOMEASSISTANT_TOKEN,SUPERVISOR_TOKEN \
  --allow-net "$PWD/server.ts"
```

`--allow-net` can be narrowed to your Home Assistant host, for example
`--allow-net=homeassistant.local:8123`.

## Permissions

The tools can do anything the token can. With an administrator's token that
includes changing and deleting automations, devices and integrations. Use a
token of a non-admin user to keep `config/*` out of reach.
