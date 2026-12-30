//! Runs the binary against a fake Home Assistant on localhost.

use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use tokio_tungstenite::tungstenite::{self, Message};

const TIMEOUT: Duration = Duration::from_secs(20);

/// Answers REST requests with their request line and authorization, and
/// WebSocket commands with the command itself.
fn fake_home_assistant() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        for stream in listener.incoming() {
            let stream = stream.unwrap();
            thread::spawn(move || {
                let mut start = [0; 18];
                while stream.peek(&mut start).unwrap() < start.len() {
                    thread::sleep(Duration::from_millis(1));
                }
                if &start == b"GET /api/websocket" {
                    fake_websocket(stream);
                } else {
                    fake_rest(stream);
                }
            });
        }
    });
    url
}

fn fake_websocket(stream: TcpStream) {
    let mut ws = tungstenite::accept(stream).unwrap();
    let send = |ws: &mut tungstenite::WebSocket<TcpStream>, value: Value| {
        ws.send(Message::text(value.to_string())).unwrap();
    };
    send(&mut ws, json!({"type": "auth_required"}));
    while let Ok(message) = ws.read() {
        let Message::Text(text) = message else {
            continue;
        };
        let message: Value = serde_json::from_str(&text).unwrap();
        if message["type"] == "auth" {
            assert_eq!(message["access_token"], "secret");
            send(&mut ws, json!({"type": "auth_ok"}));
        } else {
            let id = &message["id"];
            send(
                &mut ws,
                json!({"id": id, "type": "result", "success": true, "result": message}),
            );
        }
    }
}

fn fake_rest(stream: TcpStream) {
    let mut lines = BufReader::new(&stream).lines().map(Result::unwrap);
    let request = lines.next().unwrap();
    let authorization = lines
        .take_while(|line| !line.is_empty())
        .find_map(|line| {
            let (name, value) = line.split_once(": ")?;
            name.eq_ignore_ascii_case("authorization")
                .then(|| value.to_string())
        })
        .unwrap();
    let body = json!({"request": request, "authorization": authorization}).to_string();
    write!(
        &stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
}

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn command(url: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_home-assistant-mcp"));
    command
        .env("HOMEASSISTANT_URL", url)
        .env_remove("HOMEASSISTANT_TOKEN")
        .env_remove("SUPERVISOR_TOKEN")
        .env_remove("MCP_ALLOWED_HOSTS");
    command
}

fn initialize() -> Value {
    json!({
        "jsonrpc": "2.0", "id": 0, "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "test", "version": "0"},
        },
    })
}

fn call(tool: &str, arguments: Value) -> Value {
    json!({
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": tool, "arguments": arguments},
    })
}

/// The JSON in the text of a tool's answer.
fn content(answer: &Value) -> Value {
    assert_ne!(answer["result"]["isError"], true, "{answer}");
    let text = answer["result"]["content"][0]["text"].as_str();
    serde_json::from_str(text.unwrap_or_else(|| panic!("{answer}"))).unwrap()
}

fn assert_tools(answer: &Value) {
    let mut names: Vec<_> = answer["result"]["tools"]
        .as_array()
        .unwrap_or_else(|| panic!("{answer}"))
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["rest_request", "websocket_command"]);
}

#[test]
fn stdio() {
    let mut process = Process(
        command(&fake_home_assistant())
            .env("HOMEASSISTANT_TOKEN", "secret")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut stdin = process.0.stdin.take().unwrap();
    let stdout = process.0.stdout.take().unwrap();
    let (sender, answers) = std::sync::mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let _ = sender.send(serde_json::from_str::<Value>(&line.unwrap()).unwrap());
        }
    });
    let mut send = |message: Value| writeln!(stdin, "{message}").unwrap();
    let receive = || answers.recv_timeout(TIMEOUT).unwrap();

    send(initialize());
    assert!(receive()["result"]["capabilities"]["tools"].is_object());
    send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));

    send(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}));
    assert_tools(&receive());

    send(call(
        "websocket_command",
        json!({"command": "echo", "params": {"key": "value"}}),
    ));
    let echo = content(&receive());
    assert_eq!(echo["type"], "echo");
    assert_eq!(echo["key"], "value");

    send(call(
        "rest_request",
        json!({"method": "GET", "path": "states"}),
    ));
    let echo = content(&receive());
    assert_eq!(echo["request"], "GET /api/states HTTP/1.1");
    assert_eq!(echo["authorization"], "Bearer secret");
}

#[test]
fn http() {
    // Takes a free port and releases it for the server.
    let address = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let _process = Process(
        command(&fake_home_assistant())
            .args(["--http", &address.to_string()])
            .spawn()
            .unwrap(),
    );
    let request = |message: Value| -> Value {
        let start = Instant::now();
        let mut stream = loop {
            match TcpStream::connect(address) {
                Ok(stream) => break stream,
                Err(e) if start.elapsed() > TIMEOUT => panic!("{e}"),
                Err(_) => thread::sleep(Duration::from_millis(10)),
            }
        };
        stream.set_read_timeout(Some(TIMEOUT)).unwrap();
        let body = message.to_string();
        write!(
            stream,
            "POST /mcp HTTP/1.1\r\nHost: {address}\r\nAuthorization: Bearer secret\r\n\
             Accept: application/json, text/event-stream\r\nContent-Type: application/json\r\n\
             MCP-Protocol-Version: 2025-06-18\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        let (head, body) = response.split_once("\r\n\r\n").unwrap();
        assert!(head.starts_with("HTTP/1.1 200"), "{response}");
        serde_json::from_str(body).unwrap_or_else(|e| panic!("{e}: {response}"))
    };

    assert!(request(initialize())["result"]["capabilities"]["tools"].is_object());
    assert_tools(&request(
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}),
    ));

    // The client's token is passed on.
    let echo = content(&request(call(
        "rest_request",
        json!({"method": "GET", "path": "states"}),
    )));
    assert_eq!(echo["authorization"], "Bearer secret");
}
