//! The Model Context Protocol server that local agents such as Claude Code start.
//!
//! `tables mcp` speaks MCP over standard input and output. It answers what the tools are itself
//! and passes each call to the running app over a socket, so the app is the only thing that
//! touches the tables. It opens the app when a call finds it closed.

use std::fs::Permissions;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use rune::AppHandle;
use rune::prefs::Prefs;
use serde_json::{Value, json};

use crate::agent;
use crate::app::{APP_ID, App};

/// The version without a handshake: each request names the version it uses.
const MODERN: &str = "2026-07-28";
/// Versions that open with `initialize`, newest first.
const LEGACY: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// Has the app open without taking focus from the window in use.
pub const BEHIND: &str = "--behind";

/// How long the window has to answer. A dialog holds it up.
const ANSWER: Duration = Duration::from_secs(30);
const LAUNCH: Duration = Duration::from_secs(15);

/// Beside the saved tables, where only this person can reach it.
fn socket() -> Option<PathBuf> {
    Some(Prefs::open(APP_ID).path()?.with_file_name("agent.sock"))
}

/// Takes agents' calls while the app runs. Without a socket the app works as usual.
pub fn listen(app: AppHandle<App>) {
    std::thread::spawn(move || {
        if let Err(e) = accept(&app) {
            eprintln!("Tables can’t take calls from agents: {e}");
        }
    });
}

fn accept(app: &AppHandle<App>) -> io::Result<()> {
    let path = socket().ok_or(io::ErrorKind::NotFound)?;
    if UnixStream::connect(&path).is_ok() {
        return Err(io::ErrorKind::AddrInUse.into());
    }
    // One left by a run that has ended.
    std::fs::remove_file(&path).ok();
    let listener = UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, Permissions::from_mode(0o600))?;
    for stream in listener.incoming().flatten() {
        // An agent that hangs up early has nothing left to be told.
        answer(app, stream).ok();
    }
    Ok(())
}

/// One connection carries one call: a line in, a line out.
fn answer(app: &AppHandle<App>, mut stream: UnixStream) -> io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut line = String::new();
    BufReader::new(&stream).read_line(&mut line)?;
    let (name, args): (String, Value) = serde_json::from_str(&line)?;
    let (send, reply) = mpsc::channel();
    app.update(move |app, tx| {
        send.send(agent::prepare(app, &name, args, tx)).ok();
    });
    let reply = reply
        .recv_timeout(ANSWER)
        .unwrap_or_else(|_| Err("Tables is busy, perhaps with a dialog open.".into()))
        .and_then(agent::Response::finish);
    writeln!(stream, "{}", json!(reply))
}

/// Reads requests until the agent closes standard input.
pub fn serve() {
    let mut out = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let Ok(line) = line else { return };
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(request) => respond(&request),
            Err(e) => Some(failure(Value::Null, -32700, &e.to_string())),
        };
        if let Some(reply) = reply
            && writeln!(out, "{reply}").and_then(|()| out.flush()).is_err()
        {
            return;
        }
    }
}

fn failure(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

/// The reply to one message, or `None` for a notification.
fn respond(request: &Value) -> Option<Value> {
    let id = request.get("id")?.clone();
    let params = &request["params"];
    let asked = params["_meta"]["io.modelcontextprotocol/protocolVersion"].as_str();
    if let Some(asked) = asked.filter(|v| *v != MODERN) {
        let mut reply = failure(id, -32022, "Unsupported protocol version");
        reply["error"]["data"] = json!({"supported": [MODERN], "requested": asked});
        return Some(reply);
    }
    let info = json!({"name": "tables", "title": "Tables", "version": env!("CARGO_PKG_VERSION")});
    let mut result = match request["method"].as_str().unwrap_or_default() {
        "server/discover" => json!({
            "supportedVersions": [MODERN],
            "capabilities": {"tools": {}},
            "instructions": agent::instructions(),
            "ttlMs": 300_000,
            "cacheScope": "public",
        }),
        "initialize" => {
            let version = LEGACY
                .into_iter()
                .find(|v| params["protocolVersion"] == *v)
                .unwrap_or(LEGACY[0]);
            json!({
                "protocolVersion": version,
                "capabilities": {"tools": {}},
                "serverInfo": info,
                "instructions": agent::instructions(),
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({
            "tools": agent::tools(),
            "ttlMs": 300_000,
            "cacheScope": "public",
        }),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or_default();
            if !agent::tools().iter().any(|t| t["name"] == name) {
                return Some(failure(id, -32602, &format!("Unknown tool: {name}")));
            }
            let args = match &params["arguments"] {
                Value::Null => json!({}),
                args => args.clone(),
            };
            tool_result(name, forward(name, &args))
        }
        method => return Some(failure(id, -32601, &format!("Unknown method: {method}"))),
    };
    if asked.is_some() {
        result["resultType"] = json!("complete");
        result["_meta"] = json!({"io.modelcontextprotocol/serverInfo": info});
    }
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

/// Images are a separate MCP content block, so a client can display them alongside the range.
fn tool_result(name: &str, reply: Result<Value, String>) -> Value {
    let (text, failed, image) = match reply {
        Ok(mut data) => {
            let image = if name == "screenshot_table" {
                data.as_object_mut().and_then(|d| d.remove("png"))
            } else {
                None
            };
            (data.to_string(), false, image)
        }
        Err(e) => (e, true, None),
    };
    let mut content = vec![json!({"type": "text", "text": text})];
    if let Some(data) = image {
        content.push(json!({"type": "image", "mimeType": "image/png", "data": data}));
    }
    json!({"content": content, "isError": failed})
}

/// Has the app run a tool.
fn forward(name: &str, args: &Value) -> Result<Value, String> {
    let lost = |e: io::Error| format!("Couldn’t reach Tables: {e}");
    let path = socket().ok_or("There is no folder to keep tables in.")?;
    let mut stream = match UnixStream::connect(&path) {
        Ok(stream) => stream,
        Err(_) => launch(&path).map_err(lost)?,
    };
    stream
        .set_read_timeout(Some(ANSWER + Duration::from_secs(5)))
        .map_err(lost)?;
    writeln!(stream, "{}", json!([name, args])).map_err(lost)?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).map_err(lost)?;
    serde_json::from_str::<Result<Value, String>>(&line)
        .unwrap_or_else(|_| Err("Tables closed before it answered.".into()))
}

/// Opens the app behind the window in use, and waits until it takes calls.
fn launch(socket: &Path) -> io::Result<UnixStream> {
    let exe = std::env::current_exe()?.canonicalize()?;
    let bundle = exe
        .ancestors()
        .find(|p| p.extension().is_some_and(|e| e == "app"));
    let mut command = match bundle {
        Some(bundle) => {
            let mut open = Command::new("open");
            open.arg("-g").arg(bundle).args(["--args", BEHIND]);
            open
        }
        None => {
            let mut app = Command::new(&exe);
            app.arg(BEHIND);
            app
        }
    };
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // Outlives the agent that needed it.
        .process_group(0)
        .spawn()?;
    let start = Instant::now();
    loop {
        match UnixStream::connect(socket) {
            Ok(stream) => return Ok(stream),
            Err(e) if start.elapsed() > LAUNCH => return Err(e),
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}
