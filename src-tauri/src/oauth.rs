//! Getting an AI key without copying it by hand.
//!
//! OpenRouter: OAuth with PKCE (RFC 7636). Vocalis listens on a random port
//! of this PC only, opens OpenRouter's consent page in the browser, takes the
//! one-time code from the redirect (checking the `state` it made), and swaps
//! it for a key with the secret verifier, which never leaves this process
//! except in that HTTPS request. The key is saved like a typed one.
//!
//! The other providers have no such flow for keys, so the page opens their
//! key page and, when the person comes back, `key_on_clipboard` hands over the
//! clipboard text only if it has the shape of that provider's key.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;

pub const OPENROUTER_BASE: &str = "https://openrouter.ai/api/v1";
const AUTH_URL: &str = "https://openrouter.ai/auth";
const EXCHANGE_URL: &str = "https://openrouter.ai/api/v1/auth/keys";
/// How long the browser has to come back.
const WAIT: Duration = Duration::from_secs(300);
/// How long one browser request may take to arrive.
const READ_WAIT: Duration = Duration::from_secs(5);

static RUNNING: AtomicBool = AtomicBool::new(false);
static CANCEL: Notify = Notify::const_new();

fn random_b64(bytes: usize) -> String {
    let mut b = vec![0u8; bytes];
    crate::store::os_random(&mut b);
    URL_SAFE_NO_PAD.encode(b)
}

/// The S256 challenge for a verifier: base64url of its SHA-256, no padding.
pub fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn enc(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

pub fn auth_url(port: u16, challenge: &str, state: &str) -> String {
    let callback = format!("http://localhost:{port}/callback");
    format!(
        "{AUTH_URL}?callback_url={}&code_challenge={}&code_challenge_method=S256&state={}&key_label=Vocalis",
        enc(&callback),
        enc(challenge),
        enc(state)
    )
}

/// What a browser request to the listener means.
#[derive(Debug, PartialEq, Eq)]
pub enum Callback {
    /// The code, with the right state.
    Code(String),
    /// The person said no on OpenRouter's page.
    Denied,
    /// Anything else: another path, a wrong or missing state, a bad code.
    Other,
}

/// Reads the request line of `head` ("GET /callback?code=..&state=.. HTTP/1.1").
pub fn parse_callback(head: &str, state: &str) -> Callback {
    let line = head.lines().next().unwrap_or("");
    let mut parts = line.split(' ');
    let (Some("GET"), Some(target)) = (parts.next(), parts.next()) else {
        return Callback::Other;
    };
    let Some(query) = target.strip_prefix("/callback?") else {
        return Callback::Other;
    };
    let (mut code, mut got_state, mut error) = (None, None, false);
    for pair in query.split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        match k {
            "code" => code = Some(v),
            "state" => got_state = Some(v),
            "error" => error = true,
            _ => {}
        }
    }
    // The state is ours and URL-safe, so it comes back exactly as sent.
    if got_state.is_none_or(|s| !same(s.as_bytes(), state.as_bytes())) {
        return if error && got_state.is_none() {
            Callback::Denied
        } else {
            Callback::Other
        };
    }
    match code {
        Some(c)
            if !c.is_empty()
                && c.len() <= 512
                && c.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.~".contains(&b)) =>
        {
            Callback::Code(c.to_string())
        }
        _ if error => Callback::Denied,
        _ => Callback::Other,
    }
}

/// Equal without stopping at the first different byte.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// A key as the provider writes it: printable ASCII, no spaces, sensible length.
fn key_like(k: &str) -> bool {
    (20..=300).contains(&k.len()) && k.bytes().all(|b| b.is_ascii_graphic())
}

/// The clipboard text if it has the shape of `provider`'s key, else None.
pub fn key_shape(provider: &str, text: &str) -> Option<String> {
    let k = text.trim();
    let prefix_ok = match provider {
        "gemini" => k.starts_with("AIza"),
        "anthropic" => k.starts_with("sk-ant-"),
        "openai" => k.starts_with("sk-") || k.starts_with("gsk_"),
        _ => false,
    };
    (prefix_ok && key_like(k)).then(|| k.to_string())
}

async fn reply(mut sock: TcpStream, status: &str, body: &str) {
    let page = format!(
        "<!DOCTYPE html><html><head><meta charset=\"utf-8\"><title>Vocalis</title></head><body style=\"font:16px system-ui;margin:3em\"><p>{body}</p></body></html>"
    );
    let msg = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{page}",
        page.len()
    );
    let _ = sock.write_all(msg.as_bytes()).await;
    let _ = sock.shutdown().await;
}

/// The request head, up to 8 KB, or None if it does not come in time.
async fn read_head(sock: &mut TcpStream) -> Option<String> {
    let mut buf = Vec::with_capacity(1024);
    let mut chunk = [0u8; 1024];
    let read = async {
        loop {
            let n = sock.read(&mut chunk).await.ok()?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            if buf.windows(4).any(|w| w == b"\r\n\r\n") || buf.len() >= 8192 {
                break;
            }
        }
        Some(())
    };
    tokio::time::timeout(READ_WAIT, read).await.ok()??;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

async fn accept_either(a: &TcpListener, b: Option<&TcpListener>) -> Option<TcpStream> {
    match b {
        Some(b) => tokio::select! {
            r = a.accept() => r.ok().map(|x| x.0),
            r = b.accept() => r.ok().map(|x| x.0),
        },
        None => a.accept().await.ok().map(|x| x.0),
    }
}

/// Waits for the browser to bring back the code.
async fn wait_for_code(
    v4: &TcpListener,
    v6: Option<&TcpListener>,
    state: &str,
) -> Result<String, &'static str> {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let sock = tokio::select! {
            s = accept_either(v4, v6) => s,
            _ = tokio::time::sleep_until(deadline) => return Err("OpenRouter did not answer in time. Try again."),
            _ = CANCEL.notified() => return Err("Cancelled"),
        };
        let Some(mut sock) = sock else { continue };
        let Some(head) = read_head(&mut sock).await else {
            continue;
        };
        match parse_callback(&head, state) {
            Callback::Code(code) => {
                reply(
                    sock,
                    "200 OK",
                    "Vocalis has your OpenRouter key. You can close this tab.",
                )
                .await;
                return Ok(code);
            }
            Callback::Denied => {
                reply(sock, "200 OK", "No key was made. You can close this tab.").await;
                return Err("OpenRouter did not give a key");
            }
            // Anything else on this port is not the answer we wait for.
            Callback::Other => reply(sock, "404 Not Found", "Not found.").await,
        }
    }
}

async fn exchange(code: &str, verifier: &str) -> Result<String, &'static str> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .map_err(|_| "Could not reach OpenRouter")?;
    let res = client
        .post(EXCHANGE_URL)
        .json(&serde_json::json!({
            "code": code,
            "code_verifier": verifier,
            "code_challenge_method": "S256",
        }))
        .send()
        .await
        .map_err(|_| "Could not reach OpenRouter")?;
    if !res.status().is_success() {
        return Err("OpenRouter did not give a key");
    }
    let body: serde_json::Value = res
        .json()
        .await
        .map_err(|_| "OpenRouter did not give a key")?;
    match body.get("key").and_then(|k| k.as_str()) {
        Some(k) if key_like(k) => Ok(k.to_string()),
        _ => Err("OpenRouter did not give a key"),
    }
}

/// Runs the whole OpenRouter sign-in: returns the new key. `open` is given
/// the consent page's address to show in the browser.
pub async fn openrouter(open: impl FnOnce(&str)) -> Result<String, &'static str> {
    if RUNNING.swap(true, Ordering::SeqCst) {
        return Err("OpenRouter sign-in is already open in your browser");
    }
    let out = run(open).await;
    RUNNING.store(false, Ordering::SeqCst);
    out
}

async fn run(open: impl FnOnce(&str)) -> Result<String, &'static str> {
    let v4 = TcpListener::bind(("127.0.0.1", 0))
        .await
        .map_err(|_| "Could not start the sign-in")?;
    let port = v4
        .local_addr()
        .map_err(|_| "Could not start the sign-in")?
        .port();
    // "localhost" may resolve to ::1 first; listen there too when we can.
    let v6 = TcpListener::bind(("::1", port)).await.ok();
    let verifier = random_b64(32);
    let state = random_b64(16);
    open(&auth_url(port, &challenge(&verifier), &state));
    let code = wait_for_code(&v4, v6.as_ref(), &state).await?;
    exchange(&code, &verifier).await
}

/// Stops a sign-in that is waiting for the browser.
pub fn cancel() {
    if RUNNING.load(Ordering::SeqCst) {
        CANCEL.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_challenge_is_rfc_7636() {
        // RFC 7636, appendix B.
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        let v = random_b64(32);
        assert_eq!(v.len(), 43);
        assert_ne!(v, random_b64(32));
    }

    #[test]
    fn the_consent_url_carries_a_local_callback() {
        let u = auth_url(51423, "abc-_", "st");
        assert!(u.starts_with(
            "https://openrouter.ai/auth?callback_url=http%3A%2F%2Flocalhost%3A51423%2Fcallback&"
        ));
        assert!(u.contains("&code_challenge=abc-_&code_challenge_method=S256&state=st&"));
    }

    #[test]
    fn only_our_state_brings_a_code() {
        let ok = "GET /callback?code=c0de-1.x&state=s123 HTTP/1.1\r\nHost: localhost\r\n\r\n";
        assert_eq!(
            parse_callback(ok, "s123"),
            Callback::Code("c0de-1.x".into())
        );
        for (head, why) in [
            (
                "GET /callback?code=c0de&state=other HTTP/1.1",
                "wrong state",
            ),
            ("GET /callback?code=c0de HTTP/1.1", "no state"),
            (
                "GET /callback?code=c%3Cscript&state=s123 HTTP/1.1",
                "odd code",
            ),
            ("GET /favicon.ico HTTP/1.1", "other path"),
            ("POST /callback?code=c0de&state=s123 HTTP/1.1", "not GET"),
            ("", "empty"),
        ] {
            assert_eq!(parse_callback(head, "s123"), Callback::Other, "{why}");
        }
        assert_eq!(
            parse_callback("GET /callback?error=access_denied HTTP/1.1", "s123"),
            Callback::Denied
        );
    }

    #[test]
    fn only_key_shaped_clipboard_text_is_taken() {
        let g = "AIzaSyD-0123456789abcdefghijklmnopqrstu";
        assert_eq!(key_shape("gemini", &format!("  {g}\n")).as_deref(), Some(g));
        assert_eq!(
            key_shape("anthropic", "sk-ant-api03-0123456789abcdefghij").as_deref(),
            Some("sk-ant-api03-0123456789abcdefghij")
        );
        assert!(key_shape("openai", "sk-proj-0123456789abcdefghijkl").is_some());
        assert!(key_shape("openai", "gsk_0123456789abcdefghijkl").is_some());
        for (p, text) in [
            ("gemini", "Dear Rahim, the meeting is at 5"),
            ("gemini", "AIza short"),
            ("gemini", "sk-proj-0123456789abcdefghijkl"),
            ("openai", "my password is sk-1234567890123456789012"),
            ("anthropic", "sk-0123456789abcdefghijklmn"),
            ("other", "AIzaSyD-0123456789abcdefghijklmnopqrstu"),
        ] {
            assert_eq!(key_shape(p, text), None, "{p}: {text}");
        }
    }

    #[tokio::test]
    async fn the_listener_takes_only_the_right_answer() {
        let v4 = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = v4.local_addr().unwrap().port();
        let send = move |path: &'static str| async move {
            let mut s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            s.write_all(format!("GET {path} HTTP/1.1\r\nHost: localhost\r\n\r\n").as_bytes())
                .await
                .unwrap();
            let mut out = String::new();
            let _ = s.read_to_string(&mut out).await;
            out
        };
        let browser = tokio::spawn(async move {
            let wrong = send("/callback?code=evil&state=nope").await;
            let right = send("/callback?code=good&state=mine").await;
            (wrong, right)
        });
        let code = wait_for_code(&v4, None, "mine").await;
        let (wrong, right) = browser.await.unwrap();
        assert_eq!(code, Ok("good".to_string()));
        assert!(wrong.starts_with("HTTP/1.1 404"));
        assert!(right.starts_with("HTTP/1.1 200") && right.contains("close this tab"));
    }
}
