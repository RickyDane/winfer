//! Microsoft's side of the Teams connection: the browser sign-in (authorization code with PKCE and
//! a loopback redirect) and calls to Graph. Blocking; tokens never reach a log, an agent or the relay.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Reading only; sending is asked for when the user turns replies on.
const SCOPES: &str = "openid profile offline_access User.Read Chat.Read";
const SEND: &str = "ChatMessage.Send";

fn scopes(send: bool) -> String {
    if send { format!("{SCOPES} {SEND}") } else { SCOPES.to_string() }
}
/// How long the browser may take to come back.
const SIGN_IN_WAIT: Duration = Duration::from_secs(10 * 60);

/// Where everything is; tests point these at stand-ins.
#[derive(Clone, Debug)]
pub struct Endpoints {
    pub login: String,
    pub graph: String,
    pub relay: String,
    pub client_id: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        // Every build, also released ones: only the staging relay has the /teams route so far. Once
        // the production one does, keep staging's as long as released apps use it.
        let relay = "https://winfer-staging.danehub.com";
        let or = |name: &str, default: &str| {
            let set = if cfg!(debug_assertions) { std::env::var(name).ok().filter(|v| !v.is_empty()) } else { None };
            set.unwrap_or_else(|| default.to_string()).trim_end_matches('/').to_string()
        };
        Endpoints {
            login: or("WINFER_TEAMS_LOGIN", "https://login.microsoftonline.com"),
            graph: or("WINFER_TEAMS_GRAPH", "https://graph.microsoft.com"),
            relay: or("WINFER_TEAMS_RELAY", relay),
            client_id: or("WINFER_TEAMS_CLIENT_ID", "2e7ee5c6-f80b-4e06-9fed-fa15207a8bf3"),
        }
    }
}

impl Endpoints {
    /// What an organization's admin opens to approve winfer for everyone in it.
    pub fn admin_link(&self) -> String {
        // Both, so that turning replies on later doesn't need the admin again.
        let scope: String = scopes(true).split(' ').map(|s| if s.contains('.') { format!("https://graph.microsoft.com/{s}") } else { s.to_string() }).collect::<Vec<_>>().join(" ");
        format!("{}/organizations/v2.0/adminconsent?{}", self.login, query(&[("client_id", &self.client_id), ("scope", &scope), ("redirect_uri", "http://localhost"), ("state", "winfer")]))
    }
}

/// Why something at Microsoft didn't work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fail {
    /// Only signing in again helps.
    SignIn(String),
    /// Graph's answer: status and message.
    Http(u16, String),
    /// No answer, or a passing problem.
    Offline(String),
}

impl std::fmt::Display for Fail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Fail::SignIn(m) => f.write_str(m),
            Fail::Http(status, m) => write!(f, "Microsoft answered {status}: {m}"),
            Fail::Offline(m) => write!(f, "Couldn't reach Microsoft: {m}"),
        }
    }
}

/// `n` random bytes, base64url.
pub fn random<const N: usize>() -> String {
    URL_SAFE_NO_PAD.encode(rand::random::<[u8; N]>())
}

pub fn sha(text: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(text.as_bytes()))
}

fn query(pairs: &[(&str, &str)]) -> String {
    url::form_urlencoded::Serializer::new(String::new()).extend_pairs(pairs).finish()
}

pub fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(30))).http_status_as_error(false).build().into()
}

/// A readable reason for Entra's error codes; its own first line otherwise.
fn explain(text: &str) -> String {
    let known = [
        ("AADSTS90094", "Your organization wants an admin to approve winfer first."),
        ("AADSTS90095", "Your organization wants an admin to approve winfer first."),
        ("AADSTS65001", "winfer isn't approved for your account yet. Your organization may want an admin to do it."),
        ("AADSTS65004", "The request for access was declined."),
        ("AADSTS53003", "Your organization's access rules blocked the sign-in."),
        ("AADSTS700082", "The sign-in expired."),
        ("access_denied", "The request for access was declined."),
    ];
    match known.iter().find(|(code, _)| text.contains(code)) {
        Some((_, words)) => words.to_string(),
        None => text.lines().next().unwrap_or_default().chars().take(200).collect(),
    }
}

pub struct Tokens {
    pub access: String,
    /// Unix ms, a few minutes early.
    pub until: i64,
    /// Entra usually sends a new one; the old one stays valid otherwise.
    pub refresh: Option<String>,
    pub can_send: bool,
}

fn token(at: &Endpoints, send: bool, pairs: &[(&str, &str)]) -> Result<Tokens, Fail> {
    let scope = scopes(send);
    let mut form = vec![("client_id", at.client_id.as_str()), ("scope", scope.as_str())];
    form.extend_from_slice(pairs);
    let mut res = agent().post(format!("{}/organizations/oauth2/v2.0/token", at.login)).send_form(form).map_err(|e| Fail::Offline(e.to_string()))?;
    let status = res.status().as_u16();
    let json: Value = res.body_mut().read_json().map_err(|e| Fail::Offline(e.to_string()))?;
    if status != 200 {
        let words = explain(json["error_description"].as_str().or(json["error"].as_str()).unwrap_or("no reason given"));
        return Err(match json["error"].as_str() {
            Some("temporarily_unavailable" | "server_error") | None => Fail::Offline(words),
            _ if status == 429 || status >= 500 => Fail::Offline(words),
            _ => Fail::SignIn(words),
        });
    }
    let access = json["access_token"].as_str().ok_or_else(|| Fail::Offline("no token in the answer".into()))?.to_string();
    let seconds = json["expires_in"].as_i64().unwrap_or(3600);
    Ok(Tokens { access, until: crate::reminders::now_ms() + (seconds - 300).max(30) * 1000, refresh: json["refresh_token"].as_str().map(str::to_string),
        // Entra lists what was granted, sometimes with Graph's address in front. An app the
        // organization approved may get more than was asked for: that doesn't turn replies on.
        can_send: send && json["scope"].as_str().is_some_and(|s| s.split(' ').any(|s| s.rsplit('/').next() == Some(SEND))),
    })
}

pub fn refresh(at: &Endpoints, refresh: &str, send: bool) -> Result<Tokens, Fail> {
    token(at, send, &[("grant_type", "refresh_token"), ("refresh_token", refresh)])
}

/// A sign-in waiting for the browser.
pub struct SignIn {
    listener: TcpListener,
    redirect: String,
    state: String,
    verifier: String,
    send: bool,
    /// What to open in the browser.
    pub url: String,
}

impl SignIn {
    /// `send`: also ask for the permission to send messages.
    pub fn begin(at: &Endpoints, send: bool) -> Result<SignIn, String> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|e| e.to_string())?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        // Entra ignores the port of a registered `http://localhost`, but not of 127.0.0.1.
        let redirect = format!("http://localhost:{}", listener.local_addr().map_err(|e| e.to_string())?.port());
        let (state, verifier) = (random::<24>(), random::<48>());
        let url = format!("{}/organizations/oauth2/v2.0/authorize?{}", at.login, query(&[
            ("client_id", &at.client_id), ("response_type", "code"), ("redirect_uri", &redirect), ("response_mode", "query"), ("scope", &scopes(send)),
            ("state", &state), ("code_challenge", &sha(&verifier)), ("code_challenge_method", "S256"), ("prompt", "select_account"),
        ]));
        Ok(SignIn { listener, redirect, state, verifier, send, url })
    }

    /// Waits for the browser and trades its code for tokens; None when cancelled.
    pub fn finish(self, at: &Endpoints, cancel: &AtomicBool) -> Result<Option<Tokens>, Fail> {
        let (tx, rx) = mpsc::channel();
        let until = Instant::now() + SIGN_IN_WAIT;
        let code = loop {
            if cancel.load(Ordering::Relaxed) {
                return Ok(None);
            }
            if Instant::now() > until {
                return Err(Fail::SignIn("The sign-in took too long. Try again.".into()));
            }
            // A thread each: browsers open spare connections that never say anything.
            while let Ok((stream, _)) = self.listener.accept() {
                let (tx, state) = (tx.clone(), self.state.clone());
                std::thread::spawn(move || {
                    if let Some(answer) = callback(stream, &state) {
                        let _ = tx.send(answer);
                    }
                });
            }
            match rx.recv_timeout(Duration::from_millis(150)) {
                Ok(answer) => break answer.map_err(|e| Fail::SignIn(explain(&e)))?,
                Err(_) => continue,
            }
        };
        token(at, self.send, &[("grant_type", "authorization_code"), ("code", &code), ("redirect_uri", &self.redirect), ("code_verifier", &self.verifier)]).map(Some)
    }
}

/// Reads one request; the code (or the error) when it's Entra's answer to this sign-in.
fn callback(mut stream: TcpStream, state: &str) -> Option<Result<String, String>> {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let mut head = Vec::new();
    let mut buf = [0u8; 4096];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") {
        match stream.read(&mut buf) {
            Ok(n) if n > 0 && head.len() < 32 * 1024 => head.extend_from_slice(&buf[..n]),
            _ => return None,
        }
    }
    let head = String::from_utf8_lossy(&head);
    let answer = answer_of(head.lines().next().unwrap_or_default(), state);
    let (status, text) = match &answer {
        Some(Ok(_)) => ("200 OK", "Signed in. You can close this tab and go back to winfer."),
        Some(Err(_)) => ("200 OK", "The sign-in didn't work. Go back to winfer to see why."),
        None => ("404 Not Found", "Nothing here."),
    };
    // The script takes the used code out of the address bar and the history.
    let page = format!("<!doctype html><meta charset=utf-8><title>winfer</title><body style=\"font:16px system-ui;margin:4rem auto;max-width:28rem\"><p>{text}</p><script>history.replaceState(null,'','/')</script>");
    let _ = write!(stream, "HTTP/1.1 {status}\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {}\r\ncache-control: no-store\r\nreferrer-policy: no-referrer\r\nconnection: close\r\n\r\n{page}", page.len());
    answer
}

fn answer_of(request_line: &str, state: &str) -> Option<Result<String, String>> {
    let path = request_line.strip_prefix("GET ")?.split(' ').next()?;
    let url = url::Url::parse("http://localhost").ok()?.join(path).ok()?;
    let get = |key: &str| url.query_pairs().find(|(k, _)| k == key).map(|(_, v)| v.into_owned());
    if get("state")? != state {
        return None;
    }
    Some(match get("code") {
        Some(code) => Ok(code),
        None => Err(get("error_description").or_else(|| get("error")).unwrap_or_else(|| "no reason given".into())),
    })
}

/// One call to Graph; `path` starts after the version.
pub fn call(at: &Endpoints, access: &str, method: &str, path: &str, body: Option<&Value>) -> Result<Value, Fail> {
    let url = format!("{}/v1.0{path}", at.graph);
    let auth = format!("Bearer {access}");
    let agent = agent();
    let res = match (method, body) {
        ("POST", Some(body)) => agent.post(&url).header("authorization", &auth).send_json(body),
        ("PATCH", Some(body)) => agent.patch(&url).header("authorization", &auth).send_json(body),
        ("DELETE", _) => agent.delete(&url).header("authorization", &auth).call(),
        _ => agent.get(&url).header("authorization", &auth).call(),
    };
    let mut res = res.map_err(|e| Fail::Offline(e.to_string()))?;
    let status = res.status().as_u16();
    let text = res.body_mut().read_to_string().map_err(|e| Fail::Offline(e.to_string()))?;
    let json: Value = serde_json::from_str(&text).unwrap_or_default();
    if (200..300).contains(&status) {
        return Ok(json);
    }
    let words: String = json["error"]["message"].as_str().or(json["error"]["code"].as_str()).unwrap_or("no reason given").chars().take(300).collect();
    Err(if status == 429 || status >= 500 { Fail::Offline(format!("it answered {status}")) } else { Fail::Http(status, words) })
}

/// The decision model's numbers for `ask` (relay/src/decide.ts). Errors never name the address,
/// which is the inbox's secret half, or quote the message.
pub fn decide(hook: &str, auth: &str, ask: &Value) -> Result<Value, String> {
    let once = || {
        let mut res = agent().post(format!("{hook}/decide")).header("authorization", format!("Bearer {auth}")).send_json(ask).ok()?;
        let status = res.status().as_u16();
        Some((status, res.body_mut().read_to_string().ok()?))
    };
    let mut answer = once();
    if answer.as_ref().is_none_or(|(status, _)| *status >= 500) {
        std::thread::sleep(Duration::from_secs(1));
        answer = once();
    }
    match answer {
        Some((200, text)) => serde_json::from_str(&text).map_err(|_| "The decision model gave no clear answer.".into()),
        Some((429, _)) => Err("Too many decisions for now.".into()),
        Some((status, _)) => Err(format!("The decision model isn't available (the relay answered {status}).")),
        None => Err("Couldn't reach the relay for the decision.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_this_sign_ins_answer_counts() {
        assert_eq!(answer_of("GET /?code=abc&state=s HTTP/1.1", "s"), Some(Ok("abc".into())));
        assert_eq!(answer_of("GET /?code=abc&state=other HTTP/1.1", "s"), None);
        assert_eq!(answer_of("GET /favicon.ico HTTP/1.1", "s"), None);
        assert_eq!(answer_of("POST /?code=abc&state=s HTTP/1.1", "s"), None);
        let declined = answer_of("GET /?error=access_denied&error_description=AADSTS65004%3A+no&state=s HTTP/1.1", "s");
        assert_eq!(explain(&declined.unwrap().unwrap_err()), "The request for access was declined.");
    }

    #[test]
    fn links_carry_what_microsoft_needs() {
        let at = Endpoints { login: "https://login".into(), graph: String::new(), relay: String::new(), client_id: "app".into() };
        let sign_in = SignIn::begin(&at, false).unwrap();
        for part in ["https://login/organizations/oauth2/v2.0/authorize?client_id=app", "redirect_uri=http%3A%2F%2Flocalhost%3A", "code_challenge_method=S256", "Chat.Read"] {
            assert!(sign_in.url.contains(part), "{part}");
        }
        assert!(!sign_in.url.contains(&sign_in.verifier) && !sign_in.url.contains("ChatMessage.Send"));
        assert!(SignIn::begin(&at, true).unwrap().url.contains("ChatMessage.Send"));
        let admin = at.admin_link();
        assert!(admin.starts_with("https://login/organizations/v2.0/adminconsent?client_id=app") && admin.contains("graph.microsoft.com%2FChat.Read"));
    }
}
