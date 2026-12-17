//! Local access for scripts and AI agents (Settings, off by default).
//!
//! While it is on, the running app answers a few requests on 127.0.0.1, on a
//! random port, for whoever holds the token: dictate once and hand the text
//! back, or transcribe a file. The port and token are written to
//! `local-api.json` in the app's data folder (the person's own profile), a
//! new token every time the app starts; the command line and the MCP server
//! ([`crate::cli`]) read them from there.
//!
//! Web pages cannot use it: a request that carries an `Origin` header (every
//! page's request does) is refused, the `Host` must be 127.0.0.1 or
//! localhost (no DNS rebinding), and nothing answers CORS. History and
//! settings are not reachable.

use crate::controller::Listen;
use serde_json::{Value, json};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Where the port and token are written, in the app's data folder.
pub const INFO_FILE: &str = "local-api.json";
/// The request line and headers, and the body, may be at most this long.
const MAX_HEAD: usize = 16 * 1024;
const MAX_BODY: usize = 64 * 1024;
/// A client gets this long to send its request.
const READ_TIMEOUT: Duration = Duration::from_secs(10);

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// What the requests are answered with: the app's controller and file
/// transcription, or a fake in tests.
pub trait Backend: Send + Sync + 'static {
    fn listen(&self, l: Listen) -> BoxFuture<Result<String, String>>;
    fn transcribe(
        &self,
        path: PathBuf,
        times: bool,
        speakers: bool,
    ) -> BoxFuture<Result<String, String>>;
}

/// The port and token, as written to [`INFO_FILE`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    pub port: u16,
    pub token: String,
}

impl Info {
    pub fn json(&self) -> Value {
        json!({ "port": self.port, "token": self.token, "pid": std::process::id() })
    }

    /// Reads the file the app wrote; None when it is not there or broken.
    pub fn read(data_dir: &Path) -> Option<Info> {
        let v: Value =
            serde_json::from_str(&std::fs::read_to_string(data_dir.join(INFO_FILE)).ok()?).ok()?;
        let port = u16::try_from(v.get("port")?.as_u64()?).ok()?;
        let token = v.get("token")?.as_str()?.to_string();
        (port != 0 && token.len() >= 32).then_some(Info { port, token })
    }
}

/// The running server. Dropping it does not stop it: call [`Server::stop`].
pub struct Server {
    task: tokio::task::JoinHandle<()>,
    file: PathBuf,
    /// The port and token it answers for (read by tests; others read the file).
    #[cfg_attr(not(test), allow(dead_code))]
    pub info: Info,
}

impl Server {
    /// Starts answering on 127.0.0.1 and writes the port and a new token
    /// to the data folder.
    pub async fn start(data_dir: &Path, backend: Arc<dyn Backend>) -> std::io::Result<Server> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        let info = Info {
            port,
            token: new_token(),
        };
        let file = data_dir.join(INFO_FILE);
        std::fs::write(&file, info.json().to_string())?;
        let shared = info.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, peer)) = listener.accept().await else {
                    continue;
                };
                if !peer.ip().is_loopback() {
                    continue;
                }
                let (b, i) = (backend.clone(), shared.clone());
                tokio::spawn(async move {
                    let _ = serve(stream, &i, b.as_ref()).await;
                });
            }
        });
        Ok(Server { task, file, info })
    }

    /// Stops answering and removes the file with the token.
    pub fn stop(self) {
        self.task.abort();
        let _ = std::fs::remove_file(&self.file);
    }
}

/// 32 random bytes as hex.
fn new_token() -> String {
    let mut b = [0u8; 32];
    crate::store::os_random(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Compares without stopping at the first difference.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

/// A request, as far as this server cares.
#[derive(Debug, Default)]
struct Request {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Splits the head of a request; None when it is not HTTP/1.x.
fn parse_head(head: &str) -> Option<Request> {
    let mut lines = head.split("\r\n");
    let mut first = lines.next()?.split(' ');
    let (method, path, version) = (first.next()?, first.next()?, first.next()?);
    if !version.starts_with("HTTP/1.") || first.next().is_some() {
        return None;
    }
    let mut headers = Vec::new();
    for l in lines.filter(|l| !l.is_empty()) {
        let (k, v) = l.split_once(':')?;
        headers.push((k.trim().to_string(), v.trim().to_string()));
    }
    Some(Request {
        method: method.into(),
        path: path.into(),
        headers,
        body: vec![],
    })
}

async fn read_request(stream: &mut TcpStream) -> Result<Request, (u16, &'static str)> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 4096];
    let end = loop {
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            if i > MAX_HEAD {
                return Err((431, "Request headers too large"));
            }
            break i;
        }
        if buf.len() > MAX_HEAD {
            return Err((431, "Request headers too large"));
        }
        let n = stream
            .read(&mut chunk)
            .await
            .map_err(|_| (400, "Bad request"))?;
        if n == 0 {
            return Err((400, "Bad request"));
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = std::str::from_utf8(&buf[..end]).map_err(|_| (400, "Bad request"))?;
    let mut req = parse_head(head).ok_or((400, "Bad request"))?;
    let len: usize = match req.header("content-length") {
        Some(v) => v.parse().map_err(|_| (400, "Bad request"))?,
        None => 0,
    };
    if len > MAX_BODY {
        return Err((413, "Request too large"));
    }
    if req.header("transfer-encoding").is_some() {
        return Err((411, "Send a Content-Length"));
    }
    let mut body = buf[end + 4..].to_vec();
    while body.len() < len {
        let n = stream
            .read(&mut chunk)
            .await
            .map_err(|_| (400, "Bad request"))?;
        if n == 0 {
            return Err((400, "Bad request"));
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(len);
    req.body = body;
    Ok(req)
}

/// Whether the request may be answered: from no web page, addressed to this
/// computer, with the token. The error says why not.
fn admit(req: &Request, info: &Info) -> Result<(), (u16, &'static str)> {
    if req.header("origin").is_some() {
        return Err((403, "Requests from web pages are not accepted"));
    }
    let host_ok = req.header("host").is_some_and(|h| {
        h == format!("127.0.0.1:{}", info.port) || h == format!("localhost:{}", info.port)
    });
    if !host_ok {
        return Err((403, "Wrong host"));
    }
    let token = req
        .header("authorization")
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    if !same(token.trim(), &info.token) {
        return Err((401, "Wrong or missing token"));
    }
    Ok(())
}

fn str_arg(v: &Value, k: &str) -> String {
    v.get(k)
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

fn bool_arg(v: &Value, k: &str, default: bool) -> bool {
    v.get(k).and_then(Value::as_bool).unwrap_or(default)
}

/// Answers one admitted request: (status, JSON body).
async fn route(req: &Request, backend: &dyn Backend) -> (u16, Value) {
    let body: Value = if req.body.is_empty() {
        json!({})
    } else {
        match serde_json::from_slice(&req.body) {
            Ok(v @ Value::Object(_)) => v,
            _ => {
                return (
                    400,
                    json!({ "ok": false, "error": "The body must be a JSON object" }),
                );
            }
        }
    };
    let answer = |r: Result<String, String>| match r {
        Ok(text) => (200, json!({ "ok": true, "text": text })),
        Err(error) => (200, json!({ "ok": false, "error": error })),
    };
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/v1/status") => (
            200,
            json!({ "ok": true, "app": "vocalis", "version": env!("CARGO_PKG_VERSION") }),
        ),
        ("POST", "/v1/listen") => {
            let l = Listen {
                max_seconds: body.get("maxSeconds").and_then(Value::as_u64).unwrap_or(60),
                until_silence: bool_arg(&body, "untilSilence", true),
                style: str_arg(&body, "style"),
            };
            answer(backend.listen(l).await)
        }
        ("POST", "/v1/transcribe") => {
            let path = str_arg(&body, "path");
            if path.is_empty() {
                return (400, json!({ "ok": false, "error": "Give the file's path" }));
            }
            let path = PathBuf::from(path);
            if !path.is_absolute() {
                return (
                    400,
                    json!({ "ok": false, "error": "Give the file's full path" }),
                );
            }
            answer(
                backend
                    .transcribe(
                        path,
                        bool_arg(&body, "times", false),
                        bool_arg(&body, "speakers", false),
                    )
                    .await,
            )
        }
        (_, "/v1/status" | "/v1/listen" | "/v1/transcribe") => {
            (405, json!({ "ok": false, "error": "Method not allowed" }))
        }
        _ => (404, json!({ "ok": false, "error": "Not found" })),
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        411 => "Length Required",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        _ => "Error",
    }
}

async fn respond(stream: &mut TcpStream, status: u16, body: &Value) -> std::io::Result<()> {
    let body = body.to_string();
    let head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        reason(status),
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body.as_bytes()).await?;
    stream.shutdown().await
}

async fn serve(mut stream: TcpStream, info: &Info, backend: &dyn Backend) -> std::io::Result<()> {
    let req = match tokio::time::timeout(READ_TIMEOUT, read_request(&mut stream)).await {
        Ok(Ok(r)) => r,
        Ok(Err((status, msg))) => {
            return respond(&mut stream, status, &json!({ "ok": false, "error": msg })).await;
        }
        Err(_) => return Ok(()),
    };
    if let Err((status, msg)) = admit(&req, info) {
        return respond(&mut stream, status, &json!({ "ok": false, "error": msg })).await;
    }
    let (status, body) = route(&req, backend).await;
    respond(&mut stream, status, &body).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Fake {
        asked: Mutex<Vec<String>>,
    }

    impl Backend for Fake {
        fn listen(&self, l: Listen) -> BoxFuture<Result<String, String>> {
            self.asked.lock().unwrap().push(format!(
                "listen {} {} {}",
                l.max_seconds, l.until_silence, l.style
            ));
            Box::pin(async { Ok("Hello there.".to_string()) })
        }
        fn transcribe(
            &self,
            path: PathBuf,
            times: bool,
            speakers: bool,
        ) -> BoxFuture<Result<String, String>> {
            self.asked
                .lock()
                .unwrap()
                .push(format!("transcribe {} {times} {speakers}", path.display()));
            Box::pin(async { Err("Not an audio or video file".to_string()) })
        }
    }

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("vocalis-api-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Sends raw bytes and returns (status, JSON body).
    async fn send(port: u16, raw: String) -> (u16, Value) {
        let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        s.write_all(raw.as_bytes()).await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        let status: u16 = out[9..12].parse().unwrap();
        let body = out.split("\r\n\r\n").nth(1).unwrap_or("");
        (status, serde_json::from_str(body).unwrap_or(Value::Null))
    }

    fn post(info: &Info, path: &str, body: &str, extra: &str) -> String {
        format!(
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra}\r\n{body}",
            info.port,
            info.token,
            body.len()
        )
    }

    #[tokio::test]
    async fn the_token_file_is_written_and_removed() {
        let dir = temp_dir("file");
        let server = Server::start(&dir, Arc::new(Fake::default()))
            .await
            .unwrap();
        let read = Info::read(&dir).expect("the file is there");
        assert_eq!(read, server.info);
        assert_eq!(read.token.len(), 64);
        let first = read.token.clone();
        server.stop();
        assert!(Info::read(&dir).is_none());
        // A new start, a new token.
        let again = Server::start(&dir, Arc::new(Fake::default()))
            .await
            .unwrap();
        assert_ne!(again.info.token, first);
        again.stop();
    }

    #[tokio::test]
    async fn listen_and_transcribe_are_answered_for_the_token() {
        let dir = temp_dir("ok");
        let fake = Arc::new(Fake::default());
        let server = Server::start(&dir, fake.clone()).await.unwrap();
        let i = server.info.clone();
        let (st, v) = send(
            i.port,
            post(&i, "/v1/listen", r#"{"maxSeconds":30,"style":"brief"}"#, ""),
        )
        .await;
        assert_eq!(
            (st, v["ok"].as_bool(), v["text"].as_str()),
            (200, Some(true), Some("Hello there."))
        );
        let (st, v) = send(i.port, post(&i, "/v1/listen", "", "")).await;
        assert_eq!((st, v["ok"].as_bool()), (200, Some(true)));
        let (_, v) = send(
            i.port,
            post(
                &i,
                "/v1/transcribe",
                r#"{"path":"C:\\a\\talk.mp3","times":true}"#,
                "",
            ),
        )
        .await;
        assert_eq!(v["error"], "Not an audio or video file");
        let (st, v) = send(
            i.port,
            post(&i, "/v1/transcribe", r#"{"path":"talk.mp3"}"#, ""),
        )
        .await;
        assert_eq!(
            (st, v["error"].as_str()),
            (400, Some("Give the file's full path"))
        );
        assert_eq!(
            *fake.asked.lock().unwrap(),
            [
                "listen 30 true brief",
                "listen 60 true ",
                r"transcribe C:\a\talk.mp3 true false"
            ]
        );
        let status = format!(
            "GET /v1/status HTTP/1.1\r\nHost: localhost:{}\r\nAuthorization: Bearer {}\r\n\r\n",
            i.port, i.token
        );
        let (st, v) = send(i.port, status).await;
        assert_eq!((st, v["app"].as_str()), (200, Some("vocalis")));
        server.stop();
    }

    #[tokio::test]
    async fn web_pages_wrong_hosts_and_wrong_tokens_are_refused() {
        let dir = temp_dir("refuse");
        let fake = Arc::new(Fake::default());
        let server = Server::start(&dir, fake.clone()).await.unwrap();
        let i = server.info.clone();
        // A web page: it always sends Origin.
        let (st, _) = send(
            i.port,
            post(&i, "/v1/listen", "{}", "Origin: https://evil.example\r\n"),
        )
        .await;
        assert_eq!(st, 403);
        // DNS rebinding: the right port under another name.
        let rebound = post(&i, "/v1/listen", "{}", "").replace(
            &format!("Host: 127.0.0.1:{}", i.port),
            &format!("Host: evil.example:{}", i.port),
        );
        assert_eq!(send(i.port, rebound).await.0, 403);
        // No token, a wrong one, and one that is a prefix of the right one.
        let bare = post(&i, "/v1/listen", "{}", "")
            .replace(&format!("Authorization: Bearer {}\r\n", i.token), "");
        assert_eq!(send(i.port, bare).await.0, 401);
        let wrong = post(&i, "/v1/listen", "{}", "").replace(&i.token, &"0".repeat(64));
        assert_eq!(send(i.port, wrong).await.0, 401);
        let short = post(&i, "/v1/listen", "{}", "").replace(&i.token, &i.token[..63]);
        assert_eq!(send(i.port, short).await.0, 401);
        // Nothing reached the app.
        assert!(fake.asked.lock().unwrap().is_empty());
        server.stop();
    }

    #[tokio::test]
    async fn odd_requests_get_plain_errors() {
        let dir = temp_dir("odd");
        let server = Server::start(&dir, Arc::new(Fake::default()))
            .await
            .unwrap();
        let i = server.info.clone();
        assert_eq!(send(i.port, post(&i, "/v1/history", "{}", "")).await.0, 404);
        assert_eq!(send(i.port, post(&i, "/v1/status", "", "")).await.0, 405);
        assert_eq!(send(i.port, post(&i, "/v1/listen", "[1]", "")).await.0, 400);
        let big = post(&i, "/v1/listen", "{}", "").replace(
            "Content-Length: 2",
            &format!("Content-Length: {}", MAX_BODY + 1),
        );
        assert_eq!(send(i.port, big).await.0, 413);
        let huge_head = format!("GET / HTTP/1.1\r\nX: {}\r\n\r\n", "a".repeat(MAX_HEAD + 10));
        assert_eq!(send(i.port, huge_head).await.0, 431);
        assert_eq!(send(i.port, "nonsense\r\n\r\n".into()).await.0, 400);
        server.stop();
    }

    #[test]
    fn comparing_tokens_needs_every_byte() {
        assert!(same("abc", "abc"));
        assert!(!same("abc", "abd"));
        assert!(!same("abc", "ab"));
        assert!(!same("", "a"));
    }
}
