//! The live voice connection: microphone audio up, the model's voice, transcripts and function
//! calls down, over the Realtime API's WebSocket (replaces the webview's WebRTC peer).

use super::protocol::{self, Call};
use super::resample;
use futures_util::{SinkExt, StreamExt};
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Listening,
    Thinking,
    Speaking,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Who {
    User,
    Assistant,
}

/// What the connection reports to the app.
#[derive(Clone, Debug)]
pub enum Up {
    State(State),
    Line(Who, String),
    /// The model called functions; answer with [`Down::Results`].
    Calls(Vec<Call>),
    /// A failure; `fatal` ones aren't worth retrying.
    Error { text: String, fatal: bool },
    Closed,
}

/// What the app tells the connection.
pub enum Down {
    Results(Vec<(String, String)>),
    /// Something that happened in winfer, for the model to mention when it matters.
    Note(String),
    UpdateSession(Value),
    Mute(bool),
    /// Something the user said that was heard locally (after the wake phrase): answer it.
    Say(String),
    Stop,
}

/// The model's voice waiting to play, at the stream's rate. While it has some, it holds a
/// [`crate::playback::Playing`] guard. [`crate::playback::stop_all`] cuts the current answer off:
/// what's queued and whatever of it still arrives (until the next answer [`begins`](Self::begin)),
/// and the connection is woken to cancel it.
pub struct Player {
    queue: Mutex<VecDeque<f32>>,
    playing: Mutex<Option<crate::playback::Playing>>,
    /// The stop count when the current answer began.
    mark: AtomicU64,
    /// The current answer was cut off.
    cut: AtomicBool,
    /// Samples of the current answer item played so far, to truncate it at when cut off.
    played: AtomicU64,
    stopped: tokio::sync::Notify,
    /// [`crate::playback::stops`]; tests that mustn't see other tests' stops use their own.
    stops: fn() -> u64,
}

impl Default for Player {
    fn default() -> Self {
        Self::with_stops(crate::playback::stops)
    }
}

impl Player {
    fn with_stops(stops: fn() -> u64) -> Self {
        Self { queue: Mutex::default(), playing: Mutex::default(), mark: AtomicU64::new(stops()), cut: AtomicBool::new(false), played: AtomicU64::new(0), stopped: tokio::sync::Notify::new(), stops }
    }

    fn stopped_since_begin(&self) -> bool {
        (self.stops)() != self.mark.load(Ordering::SeqCst)
    }

    /// A new answer begins (`response.created`): what a stop before now cut off was the last one.
    pub fn begin(&self) {
        self.mark.store((self.stops)(), Ordering::SeqCst);
        self.cut.store(false, Ordering::SeqCst);
    }

    fn cut_off(&self, queue: &mut VecDeque<f32>, playing: &mut Option<crate::playback::Playing>) {
        queue.clear();
        *playing = None;
        if !self.cut.swap(true, Ordering::SeqCst) {
            self.stopped.notify_one();
        }
    }

    pub fn push(&self, samples: &[f32]) {
        let mut q = self.queue.lock();
        let mut playing = self.playing.lock();
        if self.cut.load(Ordering::SeqCst) {
            return;
        }
        // Also a stop before the first of it played, or while it was waiting for more (underrun).
        if self.stopped_since_begin() {
            return self.cut_off(&mut q, &mut playing);
        }
        q.extend(samples.iter().copied());
        if playing.is_none() && !q.is_empty() {
            *playing = Some(crate::playback::playing());
        }
    }

    /// Drops what hasn't played (the user spoke over it, or the session ended).
    pub fn clear(&self) {
        let mut q = self.queue.lock();
        q.clear();
        *self.playing.lock() = None;
    }

    /// A new answer item starts playing.
    pub fn new_item(&self) {
        self.played.store(0, Ordering::Relaxed);
    }

    /// How much of the current answer item has played, in ms.
    pub fn played_ms(&self) -> u64 {
        self.played.load(Ordering::Relaxed) * 1000 / u64::from(protocol::RATE)
    }

    /// Fills `out`; whatever isn't there is silence. Called from the audio callback: no waiting
    /// beyond the two short locks.
    pub fn pull(&self, out: &mut [f32]) {
        let mut q = self.queue.lock();
        let mut playing = self.playing.lock();
        if !q.is_empty() && self.stopped_since_begin() {
            self.cut_off(&mut q, &mut playing);
        }
        let n = out.len().min(q.len());
        self.played.fetch_add(n as u64, Ordering::Relaxed);
        for o in out {
            *o = q.pop_front().unwrap_or(0.0);
        }
        if q.is_empty() {
            *playing = None;
        }
    }
}

pub struct Config {
    pub url: String,
    pub key: String,
    pub session: Value,
    /// Start with the microphone muted (the wake listener is still hearing the request).
    pub muted: bool,
}

pub struct Handle {
    down: mpsc::UnboundedSender<Down>,
}

impl Handle {
    pub fn send(&self, d: Down) {
        let _ = self.down.send(d);
    }
}

/// Connects and runs until stopped or the socket closes. `capture` delivers microphone audio as
/// mono samples at 24 kHz; the model's voice goes into `player`.
pub fn start(config: Config, up: async_channel::Sender<Up>, capture: mpsc::UnboundedReceiver<Vec<f32>>, player: Arc<Player>) -> Handle {
    let (down, down_rx) = mpsc::unbounded_channel();
    tauri::async_runtime::spawn(async move {
        let report = up.clone();
        let leftover = player.clone();
        if let Err(text) = run(config, up, capture, player, down_rx).await {
            let _ = report.send(Up::Error { text, fatal: false }).await;
        }
        // Nothing plays (or counts as playing) after the session.
        leftover.clear();
        let _ = report.send(Up::Closed).await;
    });
    Handle { down }
}

async fn run(config: Config, up: async_channel::Sender<Up>, mut capture: mpsc::UnboundedReceiver<Vec<f32>>, player: Arc<Player>, mut down: mpsc::UnboundedReceiver<Down>) -> Result<(), String> {
    let mut request = config.url.as_str().into_client_request().map_err(|e| e.to_string())?;
    request.headers_mut().insert("Authorization", format!("Bearer {}", config.key).parse().map_err(|_| "the API key has characters a header can't carry".to_string())?);
    let (ws, _) = tokio::time::timeout(std::time::Duration::from_secs(15), tokio_tungstenite::connect_async(request))
        .await
        .map_err(|_| "Timed out connecting to OpenAI.".to_string())?
        .map_err(|e| format!("Couldn't connect to OpenAI: {e}"))?;
    let (mut sink, mut stream) = ws.split();
    let send = |v: Value| Message::text(v.to_string());
    sink.send(send(protocol::session_update(&config.session))).await.map_err(|e| e.to_string())?;
    let _ = up.send(Up::State(State::Listening)).await;

    let (mut responding, mut user_speaking, mut muted) = (false, false, config.muted);
    // The answer item whose audio is playing, to truncate when the user cuts it off.
    let mut audio_item: Option<String> = None;
    // Something heard locally (`Down::Say`) waits for an answer until the model is free.
    let mut reply_due = false;
    let mut notes: Vec<String> = Vec::new();
    let mut pending_calls: usize = 0;
    let mut outputs: Vec<(String, String)> = Vec::new();
    let mut speaking = false;
    // AI Observability (telemetry.rs): one session per connection, one trace per spoken turn.
    let ai_session = crate::telemetry::new_ai_id();
    let mut ai_trace = crate::telemetry::new_ai_id();
    let mut model = model_of_url(&config.url);
    let mut response_started = std::time::Instant::now();
    let mut call_started: std::collections::HashMap<String, (String, std::time::Instant)> = std::collections::HashMap::new();
    loop {
        tokio::select! {
            chunk = capture.recv() => {
                let Some(samples) = chunk else { break };
                if !muted {
                    sink.send(send(protocol::audio_append(&resample::to_pcm16(&samples)))).await.map_err(|e| e.to_string())?;
                }
            }
            message = down.recv() => {
                match message {
                    None | Some(Down::Stop) => break,
                    Some(Down::Mute(m)) => {
                        // What was captured while muted stays unsent.
                        if muted && !m {
                            while capture.try_recv().is_ok() {}
                        }
                        muted = m;
                    }
                    Some(Down::Say(text)) => {
                        sink.send(send(protocol::user_note(&text))).await.map_err(|e| e.to_string())?;
                        reply_due = true;
                    }
                    Some(Down::UpdateSession(s)) => sink.send(send(protocol::session_update(&s))).await.map_err(|e| e.to_string())?,
                    Some(Down::Note(text)) => {
                        notes.push(text);
                    }
                    Some(Down::Results(results)) => {
                        for (id, _) in &results {
                            if let Some((name, at)) = call_started.remove(id) {
                                crate::telemetry::ai_span(&ai_session, &ai_trace, &name, at.elapsed().as_secs_f64());
                            }
                        }
                        pending_calls = pending_calls.saturating_sub(results.len());
                        outputs.extend(results);
                        if pending_calls == 0 {
                            for (id, output) in outputs.drain(..) {
                                sink.send(send(protocol::function_output(&id, &output))).await.map_err(|e| e.to_string())?;
                            }
                            sink.send(send(protocol::response_create())).await.map_err(|e| e.to_string())?;
                        }
                    }
                }
            }
            _ = player.stopped.notified() => {
                // Cut off (the user talked over it, see `playback`): stop the answer where it was heard.
                if responding {
                    sink.send(send(protocol::response_cancel())).await.map_err(|e| e.to_string())?;
                }
                if let Some(item) = audio_item.take() {
                    sink.send(send(protocol::truncate(&item, player.played_ms()))).await.map_err(|e| e.to_string())?;
                }
                if speaking {
                    speaking = false;
                    let _ = up.send(Up::State(if responding { State::Thinking } else { State::Listening })).await;
                }
            }
            incoming = stream.next() => {
                let Some(incoming) = incoming else { break };
                let text = match incoming.map_err(|e| e.to_string())? {
                    Message::Text(t) => t,
                    Message::Close(_) => break,
                    _ => continue,
                };
                let Ok(event) = serde_json::from_str::<Value>(&text) else { continue };
                match event["type"].as_str().unwrap_or_default() {
                    "input_audio_buffer.speech_started" => {
                        user_speaking = true;
                        ai_trace = crate::telemetry::new_ai_id();
                        // Talking over the model: stop its voice at once (and anything else winfer
                        // says; the player's own stop is already done, so it doesn't cancel again).
                        player.clear();
                        crate::playback::stop_all();
                        speaking = false;
                        let _ = up.send(Up::State(State::Listening)).await;
                    }
                    "input_audio_buffer.speech_stopped" => user_speaking = false,
                    "session.created" | "session.updated" => {
                        if let Some(m) = event["session"]["model"].as_str().filter(|m| !m.is_empty()) {
                            model = m.to_string();
                        }
                    }
                    "response.created" => {
                        responding = true;
                        player.begin();
                        response_started = std::time::Instant::now();
                        let _ = up.send(Up::State(State::Thinking)).await;
                    }
                    "response.output_audio.delta" | "response.audio.delta" => {
                        use base64::Engine;
                        if let Some(item) = event["item_id"].as_str().filter(|i| audio_item.as_deref() != Some(i)) {
                            audio_item = Some(item.to_string());
                            player.new_item();
                        }
                        if let Some(bytes) = event["delta"].as_str().and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok()) {
                            player.push(&resample::from_pcm16(&bytes));
                            if !speaking {
                                speaking = true;
                                let _ = up.send(Up::State(State::Speaking)).await;
                            }
                        }
                    }
                    "conversation.item.input_audio_transcription.completed" => {
                        if let Some(t) = event["transcript"].as_str().map(str::trim).filter(|t| !t.is_empty()) {
                            let _ = up.send(Up::Line(Who::User, t.to_string())).await;
                        }
                    }
                    "response.output_audio_transcript.done" | "response.audio_transcript.done" => {
                        if let Some(t) = event["transcript"].as_str().map(str::trim).filter(|t| !t.is_empty()) {
                            let _ = up.send(Up::Line(Who::Assistant, t.to_string())).await;
                        }
                    }
                    "response.done" => {
                        responding = false;
                        speaking = false;
                        let calls = protocol::calls_of(&event["response"]);
                        let usage = &event["response"]["usage"];
                        crate::telemetry::ai_generation(crate::telemetry::AiGeneration {
                            session_id: &ai_session,
                            trace_id: &ai_trace,
                            model: &model,
                            input_tokens: usage["input_tokens"].as_u64(),
                            output_tokens: usage["output_tokens"].as_u64(),
                            latency_secs: response_started.elapsed().as_secs_f64(),
                            error: event["response"]["status"] == "failed",
                        });
                        for call in &calls {
                            call_started.insert(call.id.clone(), (call.name.clone(), std::time::Instant::now()));
                        }
                        if event["response"]["status"] == "failed" {
                            let error = &event["response"]["status_details"]["error"];
                            let fatal = protocol::fatal_message(error);
                            let text = fatal.clone().unwrap_or_else(|| error["message"].as_str().unwrap_or("OpenAI couldn't answer.").to_string());
                            let _ = up.send(Up::Error { text, fatal: fatal.is_some() }).await;
                        }
                        if calls.is_empty() {
                            let _ = up.send(Up::State(State::Listening)).await;
                        } else {
                            pending_calls += calls.len();
                            let _ = up.send(Up::State(State::Thinking)).await;
                            let _ = up.send(Up::Calls(calls)).await;
                        }
                    }
                    "error" => {
                        let error = &event["error"];
                        // A cancel or truncate that came too late (the answer was over) is harmless.
                        let code = error["code"].as_str().unwrap_or_default();
                        if code.contains("cancel") || code.contains("truncat") {
                            continue;
                        }
                        let fatal = protocol::fatal_message(error);
                        let text = fatal.clone().unwrap_or_else(|| error["message"].as_str().unwrap_or("OpenAI reported an error.").to_string());
                        let _ = up.send(Up::Error { text, fatal: fatal.is_some() }).await;
                        if fatal.is_some() {
                            break;
                        }
                    }
                    _ => {}
                }
            }
        }
        // Events from the app, and what was heard locally, wait until the model is free (a
        // response.create during an answer is refused).
        if !responding && pending_calls == 0 && (reply_due || (!user_speaking && !notes.is_empty())) {
            ai_trace = crate::telemetry::new_ai_id();
            if !user_speaking && !notes.is_empty() {
                let text = notes.drain(..).map(|n| format!("[winfer] {n}")).collect::<Vec<_>>().join("\n");
                sink.send(send(protocol::user_note(&text))).await.map_err(|e| e.to_string())?;
            }
            sink.send(send(protocol::response_create())).await.map_err(|e| e.to_string())?;
            reply_due = false;
        }
    }
    let _ = sink.close().await;
    Ok(())
}

/// The model in the Realtime URL's `model=` query, until the session names it.
fn model_of_url(url: &str) -> String {
    url::Url::parse(url).ok().and_then(|u| u.query_pairs().find(|(k, _)| k == "model").map(|(_, v)| v.into_owned())).unwrap_or_else(|| "unknown".into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_the_model_from_the_url() {
        assert_eq!(super::model_of_url("wss://api.openai.com/v1/realtime?model=gpt-realtime"), "gpt-realtime");
        assert_eq!(super::model_of_url("ws://127.0.0.1:1"), "unknown");
    }

    impl super::Player {
        fn pending(&self) -> usize {
            self.queue.lock().len()
        }

        /// Deaf to `stop_all` (other tests call it).
        fn isolated() -> Self {
            Self::with_stops(|| 0)
        }
    }

    static TEST_STOPS: AtomicU64 = AtomicU64::new(0);

    fn test_stops() -> u64 {
        TEST_STOPS.load(Ordering::SeqCst)
    }

    #[test]
    fn a_stop_cuts_the_answer_off_however_it_falls() {
        let stop = || _ = TEST_STOPS.fetch_add(1, Ordering::SeqCst);
        let p = Player::with_stops(test_stops);
        let mut out = [0.0; 4];
        // While it plays; what of it still arrives is dropped too, until the next answer.
        p.begin();
        p.push(&[0.5; 8]);
        p.pull(&mut out);
        stop();
        p.pull(&mut out);
        assert_eq!((out, p.pending()), ([0.0; 4], 0));
        p.push(&[0.5; 8]);
        assert_eq!(p.pending(), 0);
        p.begin();
        p.push(&[0.5; 8]);
        assert_eq!(p.pending(), 8);
        // Before the first of it played.
        stop();
        p.pull(&mut out);
        assert_eq!((out, p.pending()), ([0.0; 4], 0));
        // While it waited for more (underrun).
        p.begin();
        p.push(&[0.5; 4]);
        p.pull(&mut out);
        stop();
        p.push(&[0.5; 4]);
        assert_eq!(p.pending(), 0);
        assert!(p.cut.load(Ordering::SeqCst));
    }

    use super::*;
    use serde_json::json;
    use tokio::net::TcpListener;

    /// A stand-in for the Realtime API: collects what the client sends, plays a script back.
    async fn mock(script: Vec<Value>) -> (String, tokio::task::JoinHandle<Vec<Value>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_hdr_async(socket, |req: &tokio_tungstenite::tungstenite::handshake::server::Request, res| {
                assert_eq!(req.headers().get("authorization").and_then(|v| v.to_str().ok()), Some("Bearer sk-test"));
                Ok(res)
            })
            .await
            .unwrap();
            let mut received = Vec::new();
            let mut script = script.into_iter();
            while let Some(Ok(msg)) = ws.next().await {
                let Message::Text(t) = msg else { continue };
                let v: Value = serde_json::from_str(&t).unwrap();
                let kind = v["type"].as_str().unwrap_or_default().to_string();
                received.push(v);
                // Each of these messages from the client triggers the next scripted step.
                if kind == "session.update" || kind == "input_audio_buffer.append" || kind == "response.create" {
                    if let Some(next) = script.next() {
                        ws.send(Message::text(next.to_string())).await.unwrap();
                    }
                }
                if kind == "response.create" && script.len() == 0 {
                    break;
                }
            }
            received
        });
        (url, task)
    }

    async fn next_up(rx: &async_channel::Receiver<Up>) -> Up {
        tokio::time::timeout(std::time::Duration::from_secs(5), rx.recv()).await.expect("an event in time").expect("channel open")
    }

    #[tokio::test]
    async fn a_conversation_with_a_tool_call() {
        use base64::Engine;
        let voice = base64::engine::general_purpose::STANDARD.encode(resample::to_pcm16(&[0.5, -0.5, 0.25]));
        let script = vec![
            json!({ "type": "input_audio_buffer.speech_started" }),
            json!({ "type": "conversation.item.input_audio_transcription.completed", "transcript": "what are my agents doing" }),
            json!({ "type": "response.output_audio.delta", "delta": voice }),
            json!({ "type": "response.done", "response": { "status": "completed", "output": [{ "type": "function_call", "call_id": "c1", "name": "list_panes", "arguments": "{}" }] } }),
            json!({ "type": "response.output_audio_transcript.done", "transcript": "Two agents are working." }),
        ];
        let (url, server) = mock(script).await;
        let (up_tx, up_rx) = async_channel::unbounded();
        let (cap_tx, cap_rx) = mpsc::unbounded_channel();
        let player = Arc::new(Player::isolated());
        let session = protocol::session("be brief", &[], "marin", false);
        let handle = start(Config { url, key: "sk-test".into(), session, muted: false }, up_tx, cap_rx, player.clone());
        assert!(matches!(next_up(&up_rx).await, Up::State(State::Listening)));
        // Microphone audio goes up as base64 PCM and drives the mock's script forward.
        cap_tx.send(vec![0.1; 480]).unwrap();
        loop {
            match next_up(&up_rx).await {
                Up::Line(Who::User, t) => {
                    assert_eq!(t, "what are my agents doing");
                    break;
                }
                Up::State(_) => {}
                other => panic!("unexpected {other:?}"),
            }
        }
        cap_tx.send(vec![0.1; 480]).unwrap();
        cap_tx.send(vec![0.1; 480]).unwrap();
        let calls = loop {
            match next_up(&up_rx).await {
                Up::Calls(c) => break c,
                Up::State(_) => {}
                other => panic!("unexpected {other:?}"),
            }
        };
        assert_eq!((calls[0].id.as_str(), calls[0].name.as_str()), ("c1", "list_panes"));
        assert_eq!(player.pending(), 3);
        handle.send(Down::Results(vec![("c1".into(), "Workspace: 2 panes".into())]));
        let received = server.await.unwrap();
        let kinds: Vec<&str> = received.iter().map(|v| v["type"].as_str().unwrap()).collect();
        assert_eq!(kinds[0], "session.update");
        assert!(kinds.contains(&"input_audio_buffer.append"));
        let out = received.iter().find(|v| v["type"] == "conversation.item.create").expect("the tool result");
        assert_eq!((out["item"]["call_id"].as_str(), out["item"]["output"].as_str()), (Some("c1"), Some("Workspace: 2 panes")));
        assert_eq!(*kinds.last().unwrap(), "response.create");
    }

    #[tokio::test]
    async fn speaking_over_the_model_clears_its_voice() {
        let script = vec![json!({ "type": "input_audio_buffer.speech_started" })];
        let (url, _server) = mock(script).await;
        let (up_tx, up_rx) = async_channel::unbounded();
        let (_cap_tx, cap_rx) = mpsc::unbounded_channel();
        let player = Arc::new(Player::isolated());
        player.push(&[0.3; 100]);
        let handle = start(Config { url, key: "sk-test".into(), session: json!({}), muted: false }, up_tx, cap_rx, player.clone());
        assert!(matches!(next_up(&up_rx).await, Up::State(State::Listening)));
        assert!(matches!(next_up(&up_rx).await, Up::State(State::Listening)));
        assert_eq!(player.pending(), 0);
        handle.send(Down::Stop);
        loop {
            if matches!(next_up(&up_rx).await, Up::Closed) {
                break;
            }
        }
    }

    #[tokio::test]
    async fn a_refused_connection_is_reported() {
        let (up_tx, up_rx) = async_channel::unbounded();
        let (_cap_tx, cap_rx) = mpsc::unbounded_channel();
        let _handle = start(Config { url: "ws://127.0.0.1:1".into(), key: "k".into(), session: json!({}), muted: false }, up_tx, cap_rx, Arc::new(Player::isolated()));
        assert!(matches!(next_up(&up_rx).await, Up::Error { .. }));
        assert!(matches!(next_up(&up_rx).await, Up::Closed));
    }

    #[tokio::test]
    async fn cutting_the_voice_off_cancels_and_truncates_the_answer() {
        use base64::Engine;
        let voice = base64::engine::general_purpose::STANDARD.encode(resample::to_pcm16(&[0.5; 4800]));
        let script = vec![json!({ "type": "response.created" }), json!({ "type": "response.output_audio.delta", "item_id": "i1", "delta": voice })];
        let (url, server) = mock(script).await;
        let (up_tx, up_rx) = async_channel::unbounded();
        let (cap_tx, cap_rx) = mpsc::unbounded_channel();
        // Its own stop counter: other tests stop the real one at any time.
        static STOPS: AtomicU64 = AtomicU64::new(0);
        let player = Arc::new(Player::with_stops(|| STOPS.load(Ordering::SeqCst)));
        let handle = start(Config { url, key: "sk-test".into(), session: json!({}), muted: false }, up_tx, cap_rx, player.clone());
        cap_tx.send(vec![0.1; 480]).unwrap();
        while !matches!(next_up(&up_rx).await, Up::State(State::Speaking)) {}
        // 100 ms play, then the user talks over it.
        let mut out = vec![0.0; 2400];
        player.pull(&mut out);
        assert!(crate::playback::is_playing() && out[0] != 0.0);
        STOPS.fetch_add(1, Ordering::SeqCst);
        player.pull(&mut out);
        assert!(out.iter().all(|s| *s == 0.0));
        assert_eq!(player.pending(), 0);
        loop {
            if matches!(next_up(&up_rx).await, Up::State(State::Thinking)) {
                break;
            }
        }
        handle.send(Down::Stop);
        let received = server.await.unwrap();
        assert!(received.iter().any(|v| v["type"] == "response.cancel"));
        let t = received.iter().find(|v| v["type"] == "conversation.item.truncate").expect("a truncate");
        assert_eq!((t["item_id"].as_str(), t["audio_end_ms"].as_u64()), (Some("i1"), Some(100)));
    }

    #[tokio::test]
    async fn heard_requests_are_answered_and_mute_holds_until_lifted() {
        let (url, server) = mock(vec![]).await;
        let (up_tx, _up_rx) = async_channel::unbounded();
        let (cap_tx, cap_rx) = mpsc::unbounded_channel();
        let handle = start(Config { url, key: "sk-test".into(), session: json!({}), muted: true }, up_tx, cap_rx, Arc::new(Player::isolated()));
        cap_tx.send(vec![0.1; 480]).unwrap();
        handle.send(Down::Say("which agents are running?".into()));
        let received = server.await.unwrap();
        let kinds: Vec<&str> = received.iter().map(|v| v["type"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["session.update", "conversation.item.create", "response.create"]);
        assert_eq!(received[1]["item"]["content"][0]["text"], "which agents are running?");
    }

    #[tokio::test]
    async fn heard_requests_wait_for_the_answer_in_progress() {
        let (url, server) = mock(vec![json!({ "type": "response.created" })]).await;
        let (up_tx, up_rx) = async_channel::unbounded();
        let (cap_tx, cap_rx) = mpsc::unbounded_channel();
        let handle = start(Config { url, key: "sk-test".into(), session: json!({}), muted: true }, up_tx, cap_rx, Arc::new(Player::isolated()));
        cap_tx.send(vec![0.1; 480]).unwrap();
        while !matches!(next_up(&up_rx).await, Up::State(State::Thinking)) {}
        handle.send(Down::Say("stop that, open the browser".into()));
        handle.send(Down::Stop);
        let received = server.await.unwrap();
        let kinds: Vec<&str> = received.iter().map(|v| v["type"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["session.update", "conversation.item.create"]);
    }

    #[test]
    fn the_player_pads_with_silence() {
        let p = Player::isolated();
        p.push(&[1.0, 2.0]);
        let mut out = [9.0; 4];
        p.pull(&mut out);
        assert_eq!(out, [1.0, 2.0, 0.0, 0.0]);
    }
}
