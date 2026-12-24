//! A Home Assistant MCP server with two tools: one for the WebSocket API and
//! one for the REST API. Clients that run code (code mode) filter and combine
//! the answers themselves, so the tools stay raw and point to the docs.
//!
//!   home-assistant-mcp                 MCP over stdio
//!   home-assistant-mcp --http ADDR     Streamable HTTP at ADDR (any path, /mcp say)
//!
//! HOMEASSISTANT_URL is Home Assistant's address. The token is
//! HOMEASSISTANT_TOKEN (or SUPERVISOR_TOKEN); over HTTP without either, each
//! request's bearer token is passed on to Home Assistant.

use futures_util::{SinkExt, StreamExt};
use rmcp::{
    ErrorData, ServiceExt,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, ContentBlock},
    schemars,
    service::{RequestContext, RoleServer},
    tool, tool_router,
    transport::{
        stdio,
        streamable_http_server::{
            StreamableHttpServerConfig, StreamableHttpService, session::never::NeverSessionManager,
        },
    },
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::{net::TcpStream, sync::Mutex};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

const TIMEOUT: Duration = Duration::from_secs(60);

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
// A socket and the last message id sent on it.
type Slot = Arc<Mutex<Option<(Socket, u64)>>>;

struct State {
    url: String,
    token: Option<String>,
    http: ureq::Agent,
    // A WebSocket per token, opened on first use and again after it drops.
    // Commands on one socket go one at a time.
    sockets: Mutex<HashMap<String, Slot>>,
}

#[derive(Clone)]
struct Server(Arc<State>);

#[derive(Deserialize, schemars::JsonSchema)]
struct WebSocketInput {
    /// The message type, for example config/entity_registry/list
    command: String,
    /// The other fields of the message
    params: Option<Map<String, Value>>,
}

#[derive(Deserialize, schemars::JsonSchema)]
enum Method {
    #[serde(rename = "GET")]
    Get,
    #[serde(rename = "POST")]
    Post,
    #[serde(rename = "DELETE")]
    Delete,
}

#[derive(Deserialize, schemars::JsonSchema)]
struct RestInput {
    method: Method,
    /// Relative to /api/, for example config/automation/config/1679594254527
    path: String,
    /// JSON body for POST
    body: Option<Value>,
}

async fn read_json(ws: &mut Socket) -> Result<Value, String> {
    loop {
        match ws.next().await {
            Some(Ok(Message::Text(text))) => {
                return serde_json::from_str(&text).map_err(|e| e.to_string());
            }
            Some(Ok(Message::Close(_))) | None => {
                return Err("Home Assistant closed the WebSocket".into());
            }
            Some(Ok(_)) => continue,
            Some(Err(e)) => return Err(e.to_string()),
        }
    }
}

impl State {
    async fn connect(&self, token: &str) -> Result<Socket, String> {
        let url = format!(
            "ws{}/api/websocket",
            self.url.strip_prefix("http").unwrap_or(&self.url)
        );
        let (mut ws, _) = connect_async(url).await.map_err(|e| e.to_string())?;
        read_json(&mut ws).await?;
        let auth = json!({"type": "auth", "access_token": token}).to_string();
        ws.send(Message::text(auth))
            .await
            .map_err(|e| e.to_string())?;
        match read_json(&mut ws).await?["type"].as_str() {
            Some("auth_ok") => Ok(ws),
            _ => Err("Home Assistant rejected the token".into()),
        }
    }

    async fn command(
        &self,
        token: &str,
        command: &str,
        params: Map<String, Value>,
    ) -> Result<String, String> {
        let slot = self
            .sockets
            .lock()
            .await
            .entry(token.to_string())
            .or_default()
            .clone();
        let mut slot = slot.lock().await;
        if slot.is_none() {
            *slot = Some((
                tokio::time::timeout(TIMEOUT, self.connect(token))
                    .await
                    .map_err(|_| "Home Assistant didn't answer in time".to_string())??,
                0,
            ));
        }
        let (ws, last_id) = slot.as_mut().unwrap();
        *last_id += 1;
        let id = *last_id;
        let mut message = params;
        message.insert("id".into(), id.into());
        message.insert("type".into(), command.into());
        let answer = tokio::time::timeout(TIMEOUT, async {
            ws.send(Message::text(Value::Object(message).to_string()))
                .await
                .map_err(|e| e.to_string())?;
            loop {
                let answer = read_json(ws).await?;
                if answer["id"].as_u64() == Some(id) {
                    return Ok(answer);
                }
            }
        })
        .await
        .unwrap_or_else(|_| Err(format!("{command} timed out")));
        let answer = answer.inspect_err(|_| *slot = None)?;
        if answer["type"] == "pong" {
            return Ok("pong".into());
        }
        if answer["success"] != true {
            let error = &answer["error"];
            return Err(match (error["code"].as_str(), error["message"].as_str()) {
                (Some(code), Some(message)) => format!("{code}: {message}"),
                _ => format!("{command} failed"),
            });
        }
        serde_json::to_string_pretty(&answer["result"]).map_err(|e| e.to_string())
    }

    fn rest(
        &self,
        token: &str,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<String, String> {
        let path = path.trim_start_matches('/');
        let path = path
            .strip_prefix("api/")
            .unwrap_or(path)
            .trim_start_matches('/');
        let url = format!("{}/api/{path}", self.url);
        let auth = format!("Bearer {token}");
        let response = match method {
            Method::Get => self.http.get(&url).header("Authorization", &auth).call(),
            Method::Delete => self.http.delete(&url).header("Authorization", &auth).call(),
            Method::Post => self
                .http
                .post(&url)
                .header("Authorization", &auth)
                .content_type("application/json")
                .send(body.unwrap_or_else(|| json!({})).to_string()),
        };
        let mut response = response.map_err(|e| e.to_string())?;
        let status = response.status();
        let text = response
            .body_mut()
            .with_config()
            .limit(u64::MAX)
            .read_to_string()
            .map_err(|e| e.to_string())?;
        if !status.is_success() {
            return Err(format!("HTTP {status}: {text}"));
        }
        Ok(match serde_json::from_str::<Value>(&text) {
            Ok(value) => serde_json::to_string_pretty(&value).unwrap_or(text),
            Err(_) => text,
        })
    }

    fn token(&self, parts: Option<&http::request::Parts>) -> Result<String, String> {
        if let Some(token) = &self.token {
            return Ok(token.clone());
        }
        parts
            .and_then(|p| p.headers.get(http::header::AUTHORIZATION))
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(str::to_string)
            .ok_or_else(|| {
                "No Home Assistant token: set HOMEASSISTANT_TOKEN, or send a bearer token".into()
            })
    }
}

fn reply(result: Result<String, String>) -> Result<CallToolResult, ErrorData> {
    Ok(match result {
        Ok(text) => CallToolResult::success(vec![ContentBlock::text(text)]),
        Err(text) => CallToolResult::error(vec![ContentBlock::text(text)]),
    })
}

#[tool_router(server_handler)]
impl Server {
    #[tool(
        description = "Send a command to the Home Assistant WebSocket API and return its result. \
        `command` is the message type, `params` the other fields (not id or type). \
        Protocol and core commands (get_states, call_service, get_services, get_config, ...): \
        https://developers.home-assistant.io/docs/api/websocket. \
        Most other commands (config/entity_registry/*, config/device_registry/*, config/area_registry/*, \
        trace/*, recorder/*, logbook/*, energy/*, input_*/*, config_entries/*, lovelace/*, ...) are undocumented; \
        the frontend's typed calls are the best reference: https://github.com/home-assistant/frontend/tree/dev/src/data. \
        Each is defined in Home Assistant core with @websocket_api.websocket_command: \
        https://github.com/home-assistant/core/tree/dev/homeassistant/components. \
        Subscriptions (subscribe_*) return only their first answer."
    )]
    async fn websocket_command(
        &self,
        context: RequestContext<RoleServer>,
        Parameters(input): Parameters<WebSocketInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let token = match self
            .0
            .token(context.extensions.get::<http::request::Parts>())
        {
            Ok(token) => token,
            Err(e) => return reply(Err(e)),
        };
        reply(
            self.0
                .command(&token, &input.command, input.params.unwrap_or_default())
                .await,
        )
    }

    #[tool(
        description = "Call the Home Assistant REST API and return the response: JSON, or text when it isn't JSON. \
        `path` is relative to /api/ and may include a query string. \
        Endpoints (states, services, history/period, logbook, template, error_log, ...): \
        https://developers.home-assistant.io/docs/api/rest. \
        The UI's config endpoints (config/automation/config/{id}, config/script/config/{id}, config/scene/config/{id}, \
        config/config_entries/flow, config/config_entries/options/flow, ...) aren't documented there; \
        see the frontend: https://github.com/home-assistant/frontend/tree/dev/src/data. \
        Saving an automation or script config replaces it: send the whole config."
    )]
    async fn rest_request(
        &self,
        context: RequestContext<RoleServer>,
        Parameters(input): Parameters<RestInput>,
    ) -> Result<CallToolResult, ErrorData> {
        let state = self.0.clone();
        let token = match state.token(context.extensions.get::<http::request::Parts>()) {
            Ok(token) => token,
            Err(e) => return reply(Err(e)),
        };
        let result = tokio::task::spawn_blocking(move || {
            state.rest(&token, input.method, &input.path, input.body)
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
        reply(result)
    }
}

async fn serve_http(server: Server, addr: &str) -> Result<(), Box<dyn std::error::Error>> {
    let mut config = StreamableHttpServerConfig::default();
    config.legacy_session_mode = false;
    config.json_response = true;
    if let Ok(hosts) = std::env::var("MCP_ALLOWED_HOSTS") {
        config.allowed_hosts = hosts.split(',').map(str::to_string).collect();
    }
    let service = StreamableHttpService::new(
        move || Ok(server.clone()),
        Arc::new(NeverSessionManager::default()),
        config,
    );
    let listener = tokio::net::TcpListener::bind(addr).await?;
    loop {
        let (stream, _) = tokio::select! {
            accepted = listener.accept() => accepted?,
            _ = tokio::signal::ctrl_c() => return Ok(()),
        };
        let service = service.clone();
        tokio::spawn(async move {
            let handler = hyper::service::service_fn(
                move |request: hyper::Request<hyper::body::Incoming>| {
                    let mut service = service.clone();
                    async move { tower_service::Service::call(&mut service, request).await }
                },
            );
            let io = hyper_util::rt::TokioIo::new(stream);
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(io, handler)
                .await;
        });
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    // ring: no C toolchain beyond cc to build. Its lack of post-quantum key
    // exchange is why default_provider is deprecated.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let url = std::env::var("HOMEASSISTANT_URL").map_err(|_| "HOMEASSISTANT_URL is not set")?;
    let token = std::env::var("HOMEASSISTANT_TOKEN")
        .or_else(|_| std::env::var("SUPERVISOR_TOKEN"))
        .ok();
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .root_certs(ureq::tls::RootCerts::WebPki)
        .build();
    let http = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(TIMEOUT))
        .tls_config(tls)
        .build()
        .new_agent();
    let server = Server(Arc::new(State {
        url: url.trim_end_matches('/').to_string(),
        token,
        http,
        sockets: Mutex::default(),
    }));
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [] => {
            if server.0.token.is_none() {
                return Err("HOMEASSISTANT_TOKEN (or SUPERVISOR_TOKEN) is not set".into());
            }
            server.serve(stdio()).await?.waiting().await?;
        }
        [flag, addr] if flag == "--http" => serve_http(server, addr).await?,
        _ => return Err("usage: home-assistant-mcp [--http ADDR]".into()),
    }
    Ok(())
}
