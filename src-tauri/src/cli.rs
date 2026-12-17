//! The command line and the MCP server: `vocalis listen`, `vocalis
//! transcribe <file>` and `vocalis mcp`. They run without opening a window
//! and ask the running app through its local access ([`crate::local_api`]),
//! which the person turns on in Settings.

use crate::local_api::Info;
use serde_json::{Value, json};
use std::io::{BufRead, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The app's data folder, where it writes the port and token: Tauri's
/// app data folder for the identifier in tauri.conf.json.
pub fn data_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("app.vocalis.desktop"))
}

/// The words that make the exe a command-line tool instead of the app.
pub fn is_command(arg: &str) -> bool {
    matches!(
        arg,
        "listen" | "transcribe" | "mcp" | "help" | "--help" | "-h" | "--version"
    )
}

const HELP: &str = "Vocalis command line

  vocalis listen [--until-silence] [--max-seconds N] [--style STYLE] [--json]
      Records once (the Vocalis pill shows) and prints the text instead of
      typing it. Stops on the stop shortcut, after N seconds (default 60),
      or with --until-silence when you stop talking.
      STYLE: auto, formal, casual, code, brief, verbatim.

  vocalis transcribe FILE [--times] [--speakers] [--json]
      Prints the transcript of an audio or video file.

  vocalis mcp
      An MCP server on stdin/stdout with the tools dictate_once and
      transcribe_file, for AI agents.

Turn on Settings > Local access for scripts and AI agents in Vocalis first.
Exit codes: 0 done, 1 failed, 2 wrong arguments, 3 Vocalis not reachable.";

/// What the command line was asked to do.
#[derive(Debug, PartialEq)]
enum Command {
    Help,
    Version,
    Listen { body: Value, json: bool },
    Transcribe { body: Value, json: bool },
    Mcp,
}

fn parse(args: &[String]) -> Result<Command, String> {
    let Some((first, rest)) = args.split_first() else {
        return Ok(Command::Help);
    };
    let json = rest.iter().any(|a| a == "--json");
    match first.as_str() {
        "help" | "--help" | "-h" => Ok(Command::Help),
        "--version" => Ok(Command::Version),
        "mcp" => match rest.is_empty() {
            true => Ok(Command::Mcp),
            false => Err("mcp takes no arguments".into()),
        },
        "listen" => {
            let mut body = json!({ "untilSilence": false, "maxSeconds": 60 });
            let mut it = rest.iter();
            while let Some(a) = it.next() {
                match a.as_str() {
                    "--json" => {}
                    "--until-silence" => body["untilSilence"] = json!(true),
                    "--max-seconds" => {
                        let n: u64 = it
                            .next()
                            .and_then(|v| v.parse().ok())
                            .filter(|n| (1..=600).contains(n))
                            .ok_or("--max-seconds needs a number from 1 to 600")?;
                        body["maxSeconds"] = json!(n);
                    }
                    "--style" => {
                        let s = it.next().ok_or("--style needs a style name")?;
                        body["style"] = json!(s);
                    }
                    other => return Err(format!("Unknown option for listen: {other}")),
                }
            }
            Ok(Command::Listen { body, json })
        }
        "transcribe" => {
            let mut file: Option<&String> = None;
            let mut body = json!({ "times": false, "speakers": false });
            for a in rest {
                match a.as_str() {
                    "--json" => {}
                    "--times" => body["times"] = json!(true),
                    "--speakers" => body["speakers"] = json!(true),
                    o if o.starts_with("--") => {
                        return Err(format!("Unknown option for transcribe: {o}"));
                    }
                    _ if file.is_some() => return Err("Give one file".into()),
                    _ => file = Some(a),
                }
            }
            let file = file.ok_or("Give the file to transcribe")?;
            body["path"] = json!(absolute(Path::new(file)).to_string_lossy());
            Ok(Command::Transcribe { body, json })
        }
        other => Err(format!("Unknown command: {other}")),
    }
}

fn absolute(p: &Path) -> PathBuf {
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|d| d.join(p))
            .unwrap_or_else(|_| p.to_path_buf())
    }
}

/// Why a request got no answer from the app.
#[derive(Debug, PartialEq)]
pub enum Failure {
    /// Not running, or local access is off.
    Unreachable(String),
    /// The app answered with an error.
    Failed(String),
}

impl Failure {
    pub fn message(&self) -> &str {
        match self {
            Failure::Unreachable(m) | Failure::Failed(m) => m,
        }
    }
}

const NOT_REACHABLE: &str = "Vocalis is not reachable. Start Vocalis and turn on Settings > Local access for scripts and AI agents.";

/// One request to the running app; Ok with the text it answered.
pub fn request(
    info: &Info,
    path: &str,
    body: &Value,
    timeout: Duration,
) -> Result<String, Failure> {
    let unreachable = || Failure::Unreachable(NOT_REACHABLE.into());
    let mut s =
        TcpStream::connect_timeout(&([127, 0, 0, 1], info.port).into(), Duration::from_secs(3))
            .map_err(|_| unreachable())?;
    let _ = s.set_read_timeout(Some(timeout));
    let body = body.to_string();
    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        info.port,
        info.token,
        body.len()
    );
    s.write_all(req.as_bytes()).map_err(|_| unreachable())?;
    let mut out = Vec::new();
    s.take(8 * 1024 * 1024)
        .read_to_end(&mut out)
        .map_err(|_| Failure::Failed("Vocalis did not answer in time".into()))?;
    let out = String::from_utf8_lossy(&out);
    let status: u16 = out
        .get(9..12)
        .and_then(|c| c.parse().ok())
        .ok_or_else(unreachable)?;
    let v: Value = out
        .split_once("\r\n\r\n")
        .and_then(|(_, b)| serde_json::from_str(b).ok())
        .unwrap_or(Value::Null);
    if status == 401 {
        // A token from an earlier start: the app is not the one that wrote it.
        return Err(unreachable());
    }
    match (v["ok"].as_bool(), v["text"].as_str()) {
        (Some(true), Some(t)) => Ok(t.to_string()),
        _ => Err(Failure::Failed(
            v["error"]
                .as_str()
                .unwrap_or("Vocalis could not do it")
                .to_string(),
        )),
    }
}

/// A request to the app found through its data folder.
fn ask(path: &str, body: &Value, timeout: Duration) -> Result<String, Failure> {
    let info = data_dir()
        .and_then(|d| Info::read(&d))
        .ok_or_else(|| Failure::Unreachable(NOT_REACHABLE.into()))?;
    request(&info, path, body, timeout)
}

/// How long to wait for a dictation: the recording plus time to write it.
fn listen_timeout(body: &Value) -> Duration {
    Duration::from_secs(body["maxSeconds"].as_u64().unwrap_or(60) + 180)
}

/// A file can take long to upload and transcribe.
const TRANSCRIBE_TIMEOUT: Duration = Duration::from_secs(3 * 3600);

/// Runs the command line; returns the exit code.
pub fn run(args: &[String]) -> i32 {
    let cmd = match parse(args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("vocalis: {e}\n\n{HELP}");
            return 2;
        }
    };
    let (result, json) = match cmd {
        Command::Help => {
            println!("{HELP}");
            return 0;
        }
        Command::Version => {
            println!("vocalis {}", env!("CARGO_PKG_VERSION"));
            return 0;
        }
        Command::Mcp => return mcp(std::io::stdin().lock(), std::io::stdout(), ask),
        Command::Listen { body, json } => (ask("/v1/listen", &body, listen_timeout(&body)), json),
        Command::Transcribe { body, json } => {
            (ask("/v1/transcribe", &body, TRANSCRIBE_TIMEOUT), json)
        }
    };
    match (result, json) {
        (Ok(text), false) => {
            println!("{text}");
            0
        }
        (Ok(text), true) => {
            println!("{}", json!({ "ok": true, "text": text }));
            0
        }
        (Err(f), as_json) => {
            if as_json {
                println!("{}", json!({ "ok": false, "error": f.message() }));
            } else {
                eprintln!("vocalis: {}", f.message());
            }
            match f {
                Failure::Unreachable(_) => 3,
                Failure::Failed(_) => 1,
            }
        }
    }
}

// ---------- MCP ----------

/// Protocol versions this server speaks, oldest first.
const MCP_VERSIONS: [&str; 4] = ["2024-11-05", "2025-03-26", "2025-06-18", "2025-11-25"];

fn tools() -> Value {
    json!([
        {
            "name": "dictate_once",
            "title": "Dictate once",
            "description": "Ask the person to say something and get back what they said as clean text. Vocalis shows its recording pill and records from their microphone until they stop talking (or max_seconds), then writes it with their own dictionary and style. Tell the person to speak before calling it. Nothing is typed anywhere.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "max_seconds": { "type": "integer", "minimum": 1, "maximum": 600, "default": 60, "description": "The longest recording." },
                    "until_silence": { "type": "boolean", "default": true, "description": "Stop when the person stops talking." },
                    "style": { "type": "string", "enum": ["auto", "formal", "casual", "code", "brief", "verbatim"], "description": "How to write it. brief turns thinking out loud into a clear prompt. Leave out for the person's own setting." }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "transcribe_file",
            "title": "Transcribe a file",
            "description": "Transcribe an audio or video file on this computer (MP3, M4A, WAV, MP4, MOV and more, up to 2 GB). The file is sent to Gemini with the person's key and deleted there afterwards.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "The file's full path." },
                    "timestamps": { "type": "boolean", "default": false, "description": "Put the time in front of each part." },
                    "speakers": { "type": "boolean", "default": false, "description": "Label who is speaking." }
                },
                "required": ["path"],
                "additionalProperties": false
            }
        }
    ])
}

/// What a tool call becomes: the path and body of the request to the app.
fn tool_request(name: &str, args: &Value) -> Result<(&'static str, Value, Duration), String> {
    match name {
        "dictate_once" => {
            let max = args["max_seconds"].as_u64().unwrap_or(60).clamp(1, 600);
            let body = json!({
                "maxSeconds": max,
                "untilSilence": args["until_silence"].as_bool().unwrap_or(true),
                "style": args["style"].as_str().unwrap_or(""),
            });
            let t = listen_timeout(&body);
            Ok(("/v1/listen", body, t))
        }
        "transcribe_file" => {
            let path = args["path"].as_str().unwrap_or("").trim();
            if path.is_empty() {
                return Err("Give the file's full path".into());
            }
            let body = json!({
                "path": path,
                "times": args["timestamps"].as_bool().unwrap_or(false),
                "speakers": args["speakers"].as_bool().unwrap_or(false),
            });
            Ok(("/v1/transcribe", body, TRANSCRIBE_TIMEOUT))
        }
        other => Err(format!("Unknown tool: {other}")),
    }
}

/// Answers one JSON-RPC message; None for notifications.
fn handle(
    msg: &Value,
    call: &impl Fn(&str, &Value, Duration) -> Result<String, Failure>,
) -> Option<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
    // Notifications (no id) and answers to requests we never send.
    let id = id.filter(|i| !i.is_null())?;
    if method.is_empty() {
        return None;
    }
    let ok = |result: Value| Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    let err = |code: i64, message: &str| {
        Some(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }))
    };
    match method {
        "initialize" => {
            let asked = msg["params"]["protocolVersion"].as_str().unwrap_or("");
            let version = if MCP_VERSIONS.contains(&asked) {
                asked
            } else {
                MCP_VERSIONS[MCP_VERSIONS.len() - 1]
            };
            ok(json!({
                "protocolVersion": version,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "vocalis", "title": "Vocalis", "version": env!("CARGO_PKG_VERSION") },
                "instructions": "Vocalis is the person's voice typing app. dictate_once records them speaking and returns clean text; transcribe_file transcribes an audio or video file. The person must have Vocalis running with Local access for scripts and AI agents turned on."
            }))
        }
        "ping" => ok(json!({})),
        "tools/list" => ok(json!({ "tools": tools() })),
        "tools/call" => {
            let name = msg["params"]["name"].as_str().unwrap_or("");
            let args = msg["params"].get("arguments").cloned().unwrap_or(json!({}));
            let (text, is_error) = match tool_request(name, &args) {
                Ok((path, body, timeout)) => match call(path, &body, timeout) {
                    Ok(t) if t.trim().is_empty() => ("Nothing was said.".to_string(), false),
                    Ok(t) => (t, false),
                    Err(f) => (f.message().to_string(), true),
                },
                Err(e) if e.starts_with("Unknown tool") => return err(-32602, &e),
                Err(e) => (e, true),
            };
            ok(json!({ "content": [{ "type": "text", "text": text }], "isError": is_error }))
        }
        _ => err(-32601, "Method not found"),
    }
}

/// The MCP server: one JSON-RPC message per line in, one per line out.
/// Returns when the client closes stdin.
fn mcp(
    input: impl BufRead,
    mut output: impl Write,
    call: impl Fn(&str, &Value, Duration) -> Result<String, Failure>,
) -> i32 {
    for line in input.lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(Value::Array(batch)) => {
                let replies: Vec<Value> = batch.iter().filter_map(|m| handle(m, &call)).collect();
                (!replies.is_empty()).then_some(Value::Array(replies))
            }
            Ok(msg) => handle(&msg, &call),
            Err(_) => Some(
                json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "Parse error" } }),
            ),
        };
        if let Some(r) = reply
            && (writeln!(output, "{r}").is_err() || output.flush().is_err())
        {
            break;
        }
    }
    0
}

/// A release build has no console of its own: print to the one it was
/// started from. MCP clients hand over pipes instead, which work as they are.
#[cfg(windows)]
pub fn attach_console() {
    use windows_sys::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE,
    };
    // SAFETY: plain Win32 calls without pointers.
    unsafe {
        let h = GetStdHandle(STD_OUTPUT_HANDLE);
        if h.is_null() || h == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn args(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn listen_and_transcribe_arguments() {
        assert_eq!(
            parse(&args(
                "listen --until-silence --max-seconds 30 --style brief --json"
            )),
            Ok(Command::Listen {
                body: json!({ "untilSilence": true, "maxSeconds": 30, "style": "brief" }),
                json: true
            })
        );
        assert_eq!(
            parse(&args("listen")),
            Ok(Command::Listen {
                body: json!({ "untilSilence": false, "maxSeconds": 60 }),
                json: false
            })
        );
        assert!(parse(&args("listen --max-seconds 0")).is_err());
        assert!(parse(&args("listen --max-seconds 601")).is_err());
        assert!(parse(&args("listen --style")).is_err());
        assert!(parse(&args("listen --loud")).is_err());
        let Ok(Command::Transcribe { body, json: false }) =
            parse(&args("transcribe talk.mp3 --times"))
        else {
            panic!()
        };
        assert!(Path::new(body["path"].as_str().unwrap()).is_absolute());
        assert!(body["path"].as_str().unwrap().ends_with("talk.mp3"));
        assert_eq!(
            (body["times"].as_bool(), body["speakers"].as_bool()),
            (Some(true), Some(false))
        );
        assert!(parse(&args("transcribe")).is_err());
        assert!(parse(&args("transcribe a.mp3 b.mp3")).is_err());
        assert_eq!(parse(&args("mcp")), Ok(Command::Mcp));
        assert!(parse(&args("mcp now")).is_err());
        assert_eq!(parse(&[]), Ok(Command::Help));
        assert!(parse(&args("record")).is_err());
    }

    #[test]
    fn only_the_command_words_skip_the_app() {
        for a in ["listen", "transcribe", "mcp", "help", "--help", "--version"] {
            assert!(is_command(a), "{a}");
        }
        // Windows starts the app with --hidden at sign-in.
        for a in ["--hidden", "", "C:\\file.mp3", "vocalis"] {
            assert!(!is_command(a), "{a}");
        }
    }

    /// Runs MCP lines through the server with a fake app.
    fn run_mcp(
        lines: &[Value],
        answer: Result<String, Failure>,
    ) -> (Vec<Value>, Vec<(String, Value)>) {
        let input: String = lines.iter().map(|l| format!("{l}\n")).collect();
        let calls = RefCell::new(Vec::new());
        let answer = RefCell::new(Some(answer));
        let mut out = Vec::new();
        mcp(input.as_bytes(), &mut out, |path: &str, body: &Value, _| {
            calls.borrow_mut().push((path.to_string(), body.clone()));
            answer.borrow_mut().take().unwrap_or(Ok(String::new()))
        });
        let replies = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        (replies, calls.into_inner())
    }

    #[test]
    fn mcp_handshake_and_tool_list() {
        let (r, _) = run_mcp(
            &[
                json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } } }),
                json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
                json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }),
                json!({ "jsonrpc": "2.0", "id": 3, "method": "ping" }),
                json!({ "jsonrpc": "2.0", "id": 4, "method": "resources/list" }),
            ],
            Ok(String::new()),
        );
        // The notification gets no answer.
        assert_eq!(r.len(), 4);
        assert_eq!(r[0]["id"], 1);
        assert_eq!(r[0]["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(r[0]["result"]["serverInfo"]["name"], "vocalis");
        let names: Vec<&str> = r[1]["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, ["dictate_once", "transcribe_file"]);
        assert_eq!(r[2]["result"], json!({}));
        assert_eq!(r[3]["error"]["code"], -32601);
        // An unknown version gets the newest one this server speaks.
        let (r, _) = run_mcp(
            &[
                json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "protocolVersion": "1999-01-01" } }),
            ],
            Ok(String::new()),
        );
        assert_eq!(r[0]["result"]["protocolVersion"], "2025-11-25");
    }

    #[test]
    fn mcp_tools_ask_the_app() {
        let (r, calls) = run_mcp(
            &[
                json!({ "jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": { "name": "dictate_once", "arguments": { "style": "brief", "max_seconds": 900 } } }),
            ],
            Ok("Fix the login bug.".into()),
        );
        assert_eq!(r[0]["result"]["content"][0]["text"], "Fix the login bug.");
        assert_eq!(r[0]["result"]["isError"], false);
        assert_eq!(calls[0].0, "/v1/listen");
        assert_eq!(
            calls[0].1,
            json!({ "maxSeconds": 600, "untilSilence": true, "style": "brief" })
        );

        let (r, calls) = run_mcp(
            &[
                json!({ "jsonrpc": "2.0", "id": 8, "method": "tools/call", "params": { "name": "transcribe_file", "arguments": { "path": "C:\\a.mp3", "speakers": true } } }),
            ],
            Err(Failure::Unreachable(NOT_REACHABLE.into())),
        );
        assert_eq!(r[0]["result"]["isError"], true);
        assert!(
            r[0]["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("Local access")
        );
        assert_eq!(
            calls[0].1,
            json!({ "path": "C:\\a.mp3", "times": false, "speakers": true })
        );

        // A missing path never reaches the app; an unknown tool is a protocol error.
        let (r, calls) = run_mcp(
            &[
                json!({ "jsonrpc": "2.0", "id": 9, "method": "tools/call", "params": { "name": "transcribe_file", "arguments": {} } }),
                json!({ "jsonrpc": "2.0", "id": 10, "method": "tools/call", "params": { "name": "read_history" } }),
            ],
            Ok(String::new()),
        );
        assert!(calls.is_empty());
        assert_eq!(r[0]["result"]["isError"], true);
        assert_eq!(r[1]["error"]["code"], -32602);
    }

    #[test]
    fn broken_lines_get_a_parse_error_and_the_server_goes_on() {
        let input = "not json\n{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n";
        let mut out = Vec::new();
        mcp(input.as_bytes(), &mut out, |_: &str, _: &Value, _| {
            Ok(String::new())
        });
        let lines: Vec<Value> = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines[0]["error"]["code"], -32700);
        assert_eq!(lines[1]["result"], json!({}));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_command_line_talks_to_the_local_server() {
        use crate::controller::Listen;
        use crate::local_api::{Backend, BoxFuture, Server};
        struct App;
        impl Backend for App {
            fn listen(&self, l: Listen) -> BoxFuture<Result<String, String>> {
                Box::pin(async move { Ok(format!("heard {} {}", l.max_seconds, l.until_silence)) })
            }
            fn transcribe(
                &self,
                _: PathBuf,
                _: bool,
                _: bool,
            ) -> BoxFuture<Result<String, String>> {
                Box::pin(async { Err("Not an audio or video file".into()) })
            }
        }
        let dir = std::env::temp_dir().join(format!("vocalis-cli-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let server = Server::start(&dir, std::sync::Arc::new(App)).await.unwrap();
        let info = server.info.clone();
        let (a, b, c) = tokio::task::spawn_blocking(move || {
            let t = Duration::from_secs(5);
            let a = request(
                &info,
                "/v1/listen",
                &json!({ "maxSeconds": 9, "untilSilence": true }),
                t,
            );
            let b = request(&info, "/v1/transcribe", &json!({ "path": "C:\\x.txt" }), t);
            let stale = Info {
                port: info.port,
                token: "f".repeat(64),
            };
            let c = request(&stale, "/v1/listen", &json!({}), t);
            (a, b, c)
        })
        .await
        .unwrap();
        assert_eq!(a, Ok("heard 9 true".into()));
        assert_eq!(b, Err(Failure::Failed("Not an audio or video file".into())));
        assert!(matches!(c, Err(Failure::Unreachable(_))));
        let port = server.info.port;
        server.stop();
        let gone = tokio::task::spawn_blocking(move || {
            request(
                &Info {
                    port,
                    token: "a".repeat(64),
                },
                "/v1/listen",
                &json!({}),
                Duration::from_secs(2),
            )
        })
        .await
        .unwrap();
        assert!(matches!(gone, Err(Failure::Unreachable(_))));
    }
}
