# Home Assistant MCP server

An MCP server for Home Assistant with two tools:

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

It is written in Rust with [rmcp](https://github.com/modelcontextprotocol/rust-sdk)
to use little memory: about 3 MB resident when idle, and about 17 MB after
handling a 1.5 MB entity registry.

## Build

```sh
cargo build --release   # target/release/home-assistant-mcp
```

## Run

`HOMEASSISTANT_URL` is Home Assistant's address, for example
`http://homeassistant.local:8123`; `https://` works too.

### stdio

With a long-lived access token (Profile → Security) in `HOMEASSISTANT_TOKEN`
(in an add-on, `SUPERVISOR_TOKEN` works too):

```json
{
  "mcpServers": {
    "home-assistant": {
      "command": "/path/to/home-assistant-mcp",
      "env": { "HOMEASSISTANT_URL": "http://homeassistant.local:8123" }
    }
  }
}
```

### Streamable HTTP

```sh
home-assistant-mcp --http 127.0.0.1:8091
```

It answers MCP at any path (`/mcp`, say), statelessly, with JSON responses.
Without `HOMEASSISTANT_TOKEN`, each request's `Authorization: Bearer` token is
passed on to Home Assistant, so a gateway in front of it can hold the token.

It accepts only requests for `localhost`, `127.0.0.1` and `::1`; set
`MCP_ALLOWED_HOSTS` (comma-separated hosts or `host:port`) to serve other
names.

## Permissions

The tools can do anything the token can. With an administrator's token that
includes changing and deleting automations, devices and integrations. Use a
token of a non-admin user to keep `config/*` out of reach.
