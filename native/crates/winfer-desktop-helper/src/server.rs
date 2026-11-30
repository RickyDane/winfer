//! The helper's socket: a Unix domain socket in a private (0700) folder, one thread per
//! connection. A connection is admitted by its peer (same user, the app's signature), then must
//! say hello with the per-launch secret before anything else; every later frame goes to the
//! [`Service`].

use std::io::{self, Read, Write};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::peer::{Gate, PeerFacts, PeerRules, Session, admit};
use crate::proto::{Request, Response, read_frame, write_frame};
use crate::service::{Capabilities, Service, create_private_dir};

/// The socket's file name in its folder (short: `sun_path` holds 104 bytes).
pub const SOCKET: &str = "helper.sock";
/// How long a new connection may take to say hello.
pub const HELLO_TIMEOUT: Duration = Duration::from_secs(5);

/// Binds the socket in `dir`, which is made private first; a stale socket from an earlier run
/// goes, anything else in its place is an error.
pub fn bind(dir: &Path) -> io::Result<UnixListener> {
    create_private_dir(dir)?;
    let path = dir.join(SOCKET);
    match std::fs::symlink_metadata(&path) {
        Ok(m) if m.file_type().is_socket() => std::fs::remove_file(&path)?,
        Ok(_) => return Err(io::Error::other(format!("{} is in the way", path.display()))),
        Err(_) => {}
    }
    let listener = UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

/// Serves one connection until it closes or breaks the rules.
pub fn serve_connection<S: Read + Write, C: Capabilities>(stream: &mut S, peer: &PeerFacts, rules: &PeerRules, secret: &str, service: &Mutex<Service<C>>) -> io::Result<()> {
    if let Err(e) = admit(peer, rules) {
        eprintln!("winfer-desktop-helper: refused pid {}: {e}", peer.pid);
        return write_frame(stream, &Response::Error { message: format!("refused: {e}") });
    }
    let mut session = Session::new(secret);
    loop {
        let Some(req) = read_frame::<Request>(stream)? else { return Ok(()) };
        let response = match session.gate(req) {
            Gate::Reply(r) => r,
            Gate::Close(r) => return write_frame(stream, &r),
            Gate::Pass(req) => service.lock().unwrap_or_else(|p| p.into_inner()).handle(req),
        };
        write_frame(stream, &response)?;
    }
}

/// Accepts connections forever; `facts` reads who connected.
pub fn run<C: Capabilities + 'static>(listener: UnixListener, rules: PeerRules, secret: String, service: Arc<Mutex<Service<C>>>, facts: Arc<dyn Fn(&UnixStream) -> PeerFacts + Send + Sync>) {
    let secret = Arc::new(secret);
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        let (service, secret, facts) = (service.clone(), secret.clone(), facts.clone());
        std::thread::spawn(move || {
            let peer = facts(&stream);
            let _ = stream.set_read_timeout(Some(HELLO_TIMEOUT));
            // After the hello the app keeps the connection open between requests.
            let mut greeted = Greeted { inner: &mut stream, done: false };
            let _ = serve_connection(&mut greeted, &peer, &rules, &secret, &service);
        });
    }
}

/// Lifts the hello timeout once the first frame has been answered.
struct Greeted<'a> {
    inner: &'a mut UnixStream,
    done: bool,
}

impl Read for Greeted<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.inner.read(buf)
    }
}

impl Write for Greeted<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.inner.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        if !self.done {
            self.done = true;
            self.inner.set_read_timeout(None)?;
        }
        self.inner.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::peer::Signature;
    use crate::proto::{PROTOCOL, TurnInfo, UiRequest};
    use crate::service::Stubs;
    use serde_json::json;
    use winfer_core::jarvis_policy::{ProposedAction, ToolCall, Verdict};

    fn service() -> Arc<Mutex<Service<Stubs>>> {
        Arc::new(Mutex::new(Service::new(Stubs::default(), None, true)))
    }

    fn me(signature: Signature) -> PeerFacts {
        PeerFacts { uid: unsafe { libc::geteuid() }, pid: 1, signature }
    }

    fn call(s: &mut UnixStream, req: &Request) -> Option<Response> {
        write_frame(s, req).unwrap();
        read_frame(s).unwrap()
    }

    fn start(peer: PeerFacts, rules: PeerRules) -> (UnixStream, std::thread::JoinHandle<()>, Arc<Mutex<Service<Stubs>>>) {
        let (client, mut server) = UnixStream::pair().unwrap();
        let svc = service();
        let s2 = svc.clone();
        let h = std::thread::spawn(move || {
            let _ = serve_connection(&mut server, &peer, &rules, "s3cret", &s2);
        });
        (client, h, svc)
    }

    #[test]
    fn routes_requests_after_the_hello() {
        let rules = PeerRules { uid: unsafe { libc::geteuid() }, require_signature: true };
        let (mut c, h, _) = start(me(Signature::Matches), rules);
        assert!(matches!(call(&mut c, &Request::Hello { secret: "s3cret".into(), protocol: PROTOCOL }), Some(Response::Welcome { .. })));
        assert!(matches!(call(&mut c, &Request::Status), Some(Response::Status(_))));
        let close = ProposedAction::Tool(ToolCall { name: "close_pane".into(), args: json!({ "pane": 1 }), context: Default::default() });
        assert!(matches!(call(&mut c, &Request::Check { action: close, turn: TurnInfo::default() }), Some(Response::Verdict(Verdict::Ask(_)))));
        assert!(matches!(call(&mut c, &Request::Ui(UiRequest::AddDomain { label: "x".into(), domain: "bank.example".into() })), Some(Response::NeverTouch { .. })));
        drop(c);
        h.join().unwrap();
    }

    #[test]
    fn strangers_and_wrong_secrets_are_hung_up_on() {
        let rules = PeerRules { uid: unsafe { libc::geteuid() }, require_signature: true };
        // A shell started by winfer: same user, other code.
        let (mut c, h, _) = start(me(Signature::Mismatch("zsh".into())), rules);
        assert!(matches!(read_frame::<Response>(&mut c).unwrap(), Some(Response::Error { .. })));
        h.join().unwrap();
        assert_eq!(read_frame::<Response>(&mut c).unwrap(), None);

        let (mut c, h, svc) = start(me(Signature::Matches), rules);
        assert!(matches!(call(&mut c, &Request::Hello { secret: "guess".into(), protocol: PROTOCOL }), Some(Response::Error { .. })));
        h.join().unwrap();
        // Nothing reached the service.
        assert!(svc.lock().unwrap().policy().log.is_empty());

        // A UI request without the hello goes nowhere either.
        let (mut c, h, svc) = start(me(Signature::Matches), rules);
        assert!(matches!(call(&mut c, &Request::Ui(UiRequest::Remove { id: "1password".into(), confirmed_default: true })), Some(Response::Error { .. })));
        h.join().unwrap();
        assert!(svc.lock().unwrap().policy().never_touch.entries().iter().any(|e| e.id == "1password"));
    }

    #[test]
    fn binds_privately_and_replaces_stale_sockets() {
        let dir = std::env::temp_dir().join(format!("wdh-{}", rand::random::<u32>()));
        let l = bind(&dir).unwrap();
        drop(l);
        // The socket file is left behind, as after a crash.
        let l = bind(&dir).unwrap();
        assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(std::fs::metadata(dir.join(SOCKET)).unwrap().permissions().mode() & 0o777, 0o600);
        drop(l);
        std::fs::remove_file(dir.join(SOCKET)).unwrap();
        std::fs::write(dir.join(SOCKET), b"not a socket").unwrap();
        assert!(bind(&dir).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
