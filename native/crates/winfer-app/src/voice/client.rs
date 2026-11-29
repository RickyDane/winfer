//! The live voice connection: microphone audio up, the model's voice, transcripts and function
//! calls down, over the Realtime API's WebSocket (replaces the webview's WebRTC peer).

use super::protocol::{self, Call};
use super::resample;
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::sync::Arc;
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

/// Where the model's replies are spoken: in winfer's Fish Audio voice ([`Fish`]), sentence by
/// sentence as the text streams in. The model itself answers in text only.
pub trait Speech: Send + Sync {
    /// Speaks a piece of the reply begun at barge-in mark `mark`, after the ones before it.
    fn say(&self, piece: &str, mark: u64);
    /// A reply is being written (spoken updates wait meanwhile).
    fn hold(&self, open: bool);
    /// Something of a reply is still to be heard: fetching, queued or playing.
    fn active(&self) -> bool;
    /// Drops everything not heard yet (the session ends).
    fn cut(&self);
    /// [`crate::playback::stops`]; tests that mustn't see other tests' stops use their own.
    fn stops(&self) -> u64 {
        crate::playback::stops()
    }
}

/// The real one: `spoken`'s live lane, in the spoken-updates voice, for one session (once a newer
/// session started, this one's late `cut` and `hold` do nothing).
pub struct Fish {
    voice: String,
    model: String,
    session: u64,
}

impl Fish {
    /// Speaks in Fish voice `voice` with Fish model `model` (empty: the defaults).
    pub fn new(voice: String, model: String) -> Self {
        Self { voice, model, session: crate::spoken::live_session() }
    }
}

impl Speech for Fish {
    fn say(&self, piece: &str, mark: u64) {
        crate::spoken::live_say(piece, mark, &self.voice, &self.model);
    }
    fn hold(&self, open: bool) {
        crate::spoken::live_hold_for(self.session, open);
    }
    fn active(&self) -> bool {
        crate::spoken::live_active()
    }
    fn cut(&self) {
        crate::spoken::live_cut_for(self.session);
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
/// mono samples at 24 kHz; the model's replies are spoken by `speech`.
pub fn start(config: Config, up: async_channel::Sender<Up>, capture: mpsc::UnboundedReceiver<Vec<f32>>, speech: Arc<dyn Speech>) -> Handle {
    let (down, down_rx) = mpsc::unbounded_channel();
    tauri::async_runtime::spawn(async move {
        let report = up.clone();
        let leftover = speech.clone();
        if let Err(text) = run(config, up, capture, speech, down_rx).await {
            let _ = report.send(Up::Error { text, fatal: false }).await;
        }
        // Nothing of it is heard after the session.
        leftover.cut();
        let _ = report.send(Up::Closed).await;
    });
    Handle { down }
}

async fn run(config: Config, up: async_channel::Sender<Up>, mut capture: mpsc::UnboundedReceiver<Vec<f32>>, speech: Arc<dyn Speech>, mut down: mpsc::UnboundedReceiver<Down>) -> Result<(), String> {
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
    // The reply being written: split into pieces to speak, and the barge-in mark it dies with.
    let mut sentences = crate::spoken::Sentences::default();
    let mut reply_mark = speech.stops();
    let mut reply_text = String::new();
    // A barge-in cut the reply off: its text is dropped and the response cancelled (once).
    let mut cut = false;
    let mut tick = tokio::time::interval(std::time::Duration::from_millis(50));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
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
            _ = tick.tick() => {
                // Cut off (the user talked over it, see `playback`): the rest of the reply isn't
                // spoken, and the model stops writing it.
                if !cut && speech.stops() != reply_mark {
                    cut = true;
                    if responding {
                        sink.send(send(protocol::response_cancel())).await.map_err(|e| e.to_string())?;
                    }
                }
                // The HUD follows what's heard, not what's written.
                let audible = !cut && speech.active();
                if audible != speaking {
                    speaking = audible;
                    let state = if audible { State::Speaking } else if responding || pending_calls > 0 { State::Thinking } else { State::Listening };
                    let _ = up.send(Up::State(state)).await;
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
                        // says). The server cancels the reply itself (interrupt_response).
                        crate::playback::stop_all();
                        cut = true;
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
                        // A new reply: a stop from before doesn't cut it.
                        reply_mark = speech.stops();
                        cut = false;
                        sentences = Default::default();
                        reply_text.clear();
                        speech.hold(true);
                        response_started = std::time::Instant::now();
                        if !speaking {
                            let _ = up.send(Up::State(State::Thinking)).await;
                        }
                    }
                    "response.output_text.delta" | "response.text.delta" => {
                        let delta = event["delta"].as_str().unwrap_or_default();
                        reply_text.push_str(delta);
                        if !cut {
                            for piece in sentences.push(delta) {
                                speech.say(&piece, reply_mark);
                            }
                        }
                    }
                    "response.output_text.done" | "response.text.done" => {
                        if !cut && let Some(piece) = sentences.finish() {
                            speech.say(&piece, reply_mark);
                        }
                        let full = event["text"].as_str().map(str::to_string).unwrap_or_else(|| std::mem::take(&mut reply_text));
                        if !full.trim().is_empty() {
                            let _ = up.send(Up::Line(Who::Assistant, full.trim().to_string())).await;
                        }
                        reply_text.clear();
                    }
                    "conversation.item.input_audio_transcription.completed" => {
                        if let Some(t) = event["transcript"].as_str().map(str::trim).filter(|t| !t.is_empty()) {
                            let _ = up.send(Up::Line(Who::User, t.to_string())).await;
                        }
                    }
                    "response.done" => {
                        responding = false;
                        speech.hold(false);
                        if !cut && let Some(piece) = sentences.finish() {
                            speech.say(&piece, reply_mark);
                        }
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
                        // While its words are still to be heard, the HUD stays on Speaking (the tick
                        // moves it on when they're over), not flickering to Listening or Thinking.
                        let audible = speaking || (!cut && speech.active());
                        if calls.is_empty() {
                            if !audible {
                                let _ = up.send(Up::State(State::Listening)).await;
                            }
                        } else {
                            pending_calls += calls.len();
                            if !audible {
                                let _ = up.send(Up::State(State::Thinking)).await;
                            }
                            let _ = up.send(Up::Calls(calls)).await;
                        }
                    }
                    "error" => {
                        let error = &event["error"];
                        // A cancel that came too late (the answer was over) is harmless.
                        let code = error["code"].as_str().unwrap_or_default();
                        if code.contains("cancel") {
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
    // Silent at once (not after the close, which can take a while).
    speech.cut();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), sink.close()).await;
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

    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use tokio::net::TcpListener;

    /// Records what would be spoken; its own stop counter (other tests stop the real one).
    #[derive(Default)]
    struct Heard {
        pieces: parking_lot::Mutex<Vec<String>>,
        stops: AtomicU64,
        active: AtomicBool,
        cut: AtomicBool,
    }

    impl Speech for Heard {
        fn say(&self, piece: &str, _mark: u64) {
            self.pieces.lock().push(piece.to_string());
            self.active.store(true, Ordering::SeqCst);
        }
        fn hold(&self, _open: bool) {}
        fn active(&self) -> bool {
            self.active.load(Ordering::SeqCst)
        }
        fn cut(&self) {
            self.cut.store(true, Ordering::SeqCst);
        }
        fn stops(&self) -> u64 {
            self.stops.load(Ordering::SeqCst)
        }
    }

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
        let script = vec![
            json!({ "type": "response.created" }),
            json!({ "type": "conversation.item.input_audio_transcription.completed", "transcript": "what are my agents doing" }),
            json!({ "type": "response.output_text.delta", "delta": "Let me look. " }),
            json!({ "type": "response.done", "response": { "status": "completed", "output": [{ "type": "function_call", "call_id": "c1", "name": "list_panes", "arguments": "{}" }] } }),
            json!({ "type": "response.output_text.done", "text": "Two agents are working." }),
        ];
        let (url, server) = mock(script).await;
        let (up_tx, up_rx) = async_channel::unbounded();
        let (cap_tx, cap_rx) = mpsc::unbounded_channel();
        let heard = Arc::new(Heard::default());
        let session = protocol::session("be brief", &[], false);
        let handle = start(Config { url, key: "sk-test".into(), session, muted: false }, up_tx, cap_rx, heard.clone());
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
        // The text it wrote is spoken by winfer (the rest of a reply when it's done).
        assert_eq!(*heard.pieces.lock(), ["Let me look."]);
        handle.send(Down::Results(vec![("c1".into(), "Workspace: 2 panes".into())]));
        let received = server.await.unwrap();
        let kinds: Vec<&str> = received.iter().map(|v| v["type"].as_str().unwrap()).collect();
        assert_eq!(kinds[0], "session.update");
        assert_eq!(received[0]["session"]["output_modalities"], json!(["text"]));
        assert!(kinds.contains(&"input_audio_buffer.append"));
        let out = received.iter().find(|v| v["type"] == "conversation.item.create").expect("the tool result");
        assert_eq!((out["item"]["call_id"].as_str(), out["item"]["output"].as_str()), (Some("c1"), Some("Workspace: 2 panes")));
        assert_eq!(*kinds.last().unwrap(), "response.create");
    }

    #[tokio::test]
    async fn the_reply_is_spoken_sentence_by_sentence_and_the_hud_follows_it() {
        let script = vec![
            json!({ "type": "response.created" }),
            json!({ "type": "response.output_text.delta", "delta": "Two agents are running right now, " }),
            json!({ "type": "response.output_text.delta", "delta": "one builds the app. All good." }),
        ];
        let (url, _server) = mock(script).await;
        let (up_tx, up_rx) = async_channel::unbounded();
        let (cap_tx, cap_rx) = mpsc::unbounded_channel();
        let heard = Arc::new(Heard::default());
        let handle = start(Config { url, key: "sk-test".into(), session: json!({}), muted: false }, up_tx, cap_rx, heard.clone());
        for _ in 0..3 {
            cap_tx.send(vec![0.1; 480]).unwrap();
        }
        while !matches!(next_up(&up_rx).await, Up::State(State::Speaking)) {}
        assert_eq!(*heard.pieces.lock(), ["Two agents are running right now,", "one builds the app."]);
        // Played out: back to listening.
        heard.active.store(false, Ordering::SeqCst);
        while !matches!(next_up(&up_rx).await, Up::State(State::Thinking | State::Listening)) {}
        handle.send(Down::Stop);
        while !matches!(next_up(&up_rx).await, Up::Closed) {}
        assert!(heard.cut.load(Ordering::SeqCst), "nothing is heard after the session");
    }

    /// A short reply that's over before its words are heard: Speaking, never Listening first; and
    /// a tool call while it plays doesn't switch the HUD to Thinking under it.
    #[tokio::test]
    async fn the_hud_waits_for_the_words_to_be_heard() {
        for done in [json!({ "type": "response.done", "response": { "status": "completed", "output": [] } }), json!({ "type": "response.done", "response": { "status": "completed", "output": [{ "type": "function_call", "call_id": "c1", "name": "list_panes", "arguments": "{}" }] } })] {
            let tool = !done["response"]["output"].as_array().unwrap().is_empty();
            let script = vec![json!({ "type": "response.created" }), json!({ "type": "response.output_text.delta", "delta": "Sure! " }), done];
            let (url, _server) = mock(script).await;
            let (up_tx, up_rx) = async_channel::unbounded();
            let (cap_tx, cap_rx) = mpsc::unbounded_channel();
            let heard = Arc::new(Heard::default());
            let handle = start(Config { url, key: "sk-test".into(), session: json!({}), muted: false }, up_tx, cap_rx, heard.clone());
            assert!(matches!(next_up(&up_rx).await, Up::State(State::Listening)));
            cap_tx.send(vec![0.1; 480]).unwrap();
            cap_tx.send(vec![0.1; 480]).unwrap();
            let mut states = Vec::new();
            loop {
                match next_up(&up_rx).await {
                    Up::State(State::Speaking) => break,
                    Up::State(s) => states.push(s),
                    Up::Calls(_) => {}
                    other => panic!("unexpected {other:?}"),
                }
            }
            assert_eq!(states, [State::Thinking], "tool call: {tool}");
            // Heard out: Thinking while the tool runs, else Listening.
            heard.active.store(false, Ordering::SeqCst);
            loop {
                match next_up(&up_rx).await {
                    Up::State(s) => {
                        assert_eq!(s, if tool { State::Thinking } else { State::Listening });
                        break;
                    }
                    Up::Calls(_) => {}
                    other => panic!("unexpected {other:?}"),
                }
            }
            handle.send(Down::Stop);
            while !matches!(next_up(&up_rx).await, Up::Closed) {}
        }
    }

    #[tokio::test]
    async fn talking_over_the_reply_cancels_it_and_drops_the_rest() {
        let script = vec![
            json!({ "type": "response.created" }),
            json!({ "type": "response.output_text.delta", "delta": "Sure! " }),
            json!({ "type": "response.output_text.delta", "delta": "Here is a long story about everything. " }),
        ];
        let (url, server) = mock(script).await;
        let (up_tx, up_rx) = async_channel::unbounded();
        let (cap_tx, cap_rx) = mpsc::unbounded_channel();
        let heard = Arc::new(Heard::default());
        let handle = start(Config { url, key: "sk-test".into(), session: json!({}), muted: false }, up_tx, cap_rx, heard.clone());
        cap_tx.send(vec![0.1; 480]).unwrap();
        while !matches!(next_up(&up_rx).await, Up::State(State::Speaking)) {}
        assert_eq!(*heard.pieces.lock(), ["Sure!"]);
        // The user talks over it (stop_all), then more of the reply arrives.
        heard.stops.fetch_add(1, Ordering::SeqCst);
        while !matches!(next_up(&up_rx).await, Up::State(State::Thinking)) {}
        cap_tx.send(vec![0.1; 480]).unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert_eq!(*heard.pieces.lock(), ["Sure!"]);
        handle.send(Down::Stop);
        let received = server.await.unwrap();
        assert_eq!(received.iter().filter(|v| v["type"] == "response.cancel").count(), 1);
    }

    #[tokio::test]
    async fn speaking_over_the_model_stops_its_voice() {
        let script = vec![json!({ "type": "input_audio_buffer.speech_started" })];
        let (url, _server) = mock(script).await;
        let (up_tx, up_rx) = async_channel::unbounded();
        let (_cap_tx, cap_rx) = mpsc::unbounded_channel();
        let before = crate::playback::stops();
        let handle = start(Config { url, key: "sk-test".into(), session: json!({}), muted: false }, up_tx, cap_rx, Arc::new(Heard::default()));
        assert!(matches!(next_up(&up_rx).await, Up::State(State::Listening)));
        assert!(matches!(next_up(&up_rx).await, Up::State(State::Listening)));
        assert!(crate::playback::stopped_since(before));
        handle.send(Down::Stop);
        while !matches!(next_up(&up_rx).await, Up::Closed) {}
    }

    #[tokio::test]
    async fn a_refused_connection_is_reported() {
        let (up_tx, up_rx) = async_channel::unbounded();
        let (_cap_tx, cap_rx) = mpsc::unbounded_channel();
        let _handle = start(Config { url: "ws://127.0.0.1:1".into(), key: "k".into(), session: json!({}), muted: false }, up_tx, cap_rx, Arc::new(Heard::default()));
        assert!(matches!(next_up(&up_rx).await, Up::Error { .. }));
        assert!(matches!(next_up(&up_rx).await, Up::Closed));
    }

    #[tokio::test]
    async fn heard_requests_are_answered_and_mute_holds_until_lifted() {
        let (url, server) = mock(vec![]).await;
        let (up_tx, _up_rx) = async_channel::unbounded();
        let (cap_tx, cap_rx) = mpsc::unbounded_channel();
        let handle = start(Config { url, key: "sk-test".into(), session: json!({}), muted: true }, up_tx, cap_rx, Arc::new(Heard::default()));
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
        let handle = start(Config { url, key: "sk-test".into(), session: json!({}), muted: true }, up_tx, cap_rx, Arc::new(Heard::default()));
        cap_tx.send(vec![0.1; 480]).unwrap();
        while !matches!(next_up(&up_rx).await, Up::State(State::Thinking)) {}
        handle.send(Down::Say("stop that, open the browser".into()));
        handle.send(Down::Stop);
        let received = server.await.unwrap();
        let kinds: Vec<&str> = received.iter().map(|v| v["type"].as_str().unwrap()).collect();
        assert_eq!(kinds, ["session.update", "conversation.item.create"]);
    }
}
