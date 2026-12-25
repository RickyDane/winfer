// Recording on the phone itself: the browser's speech recognition turns what the microphone hears
// into text, piece by piece, and the computer gets the pieces (`transcripts.call` `add`). It lives
// outside React, so it runs on while the user moves through the app. What the computer doesn't have
// yet stays in this browser's storage. A web app can't listen in the background: it pauses while
// the phone is locked or another app is in front.
import { useSyncExternalStore } from "react";
import type { ClientState, DesktopClient } from "./client";
import { has } from "./features";
import type { TranscriptSegment } from "./protocol";

interface SpeechResult {
  isFinal?: boolean;
  0: { transcript: string };
}
export interface Speech {
  start(): void;
  stop(): void;
  onresult: ((e: { results: ArrayLike<SpeechResult> }) => void) | null;
  onerror: ((e: { error: string }) => void) | null;
  onend: (() => void) | null;
  continuous: boolean;
  interimResults: boolean;
  lang: string;
}
type SpeechCtor = new () => Speech;

export interface Recording {
  /** Names it to the computer, so sending something again adds nothing twice. */
  key: string;
  /** The computer it goes to (its pairing). */
  machine: string;
  started: number;
  segments: TranscriptSegment[];
  /** Segments the computer has. */
  sent: number;
  ended?: number;
  /** Why it couldn't be sent the last time. */
  error?: string;
}

export interface RecorderState {
  /** The one running. */
  active: Recording | null;
  /** Said, but not final yet. */
  interim: string;
  /** Why it hears nothing at the moment. */
  paused: string | null;
  stopping: boolean;
  /** Why it stopped by itself, or never started. */
  error: string | null;
  /** Finished ones the computer doesn't have (completely) yet. */
  waiting: Recording[];
}

export interface RecorderEnv {
  speech: SpeechCtor | undefined;
  store: Pick<Storage, "getItem" | "setItem" | "removeItem"> | null;
  now(): number;
  visible(): boolean;
  /** Android's recognition repeats itself when it runs on; there each sentence is a session. */
  continuous: boolean;
  /** The pairing in use when there's only one. */
  only(): string;
}

const STORE = "winfer.recordings";
/** Text that didn't change for this long is a sentence: some browsers never call it final. */
const SETTLED = 2_500;
/** The last words have to come within this. */
const LAST_WORDS = 3_000;
const BATCH = 200;
/** Recognition that ends at once this often doesn't work here. */
const FUTILE = 6;

const FATAL: Record<string, string> = {
  "not-allowed": "The microphone or speech recognition isn't allowed for this app. Allow it in the browser's settings; on an iPhone, Siri & Dictation must be on.",
  "service-not-allowed": "Speech recognition isn't available here. On an iPhone, turn on Siri & Dictation, or open the app in Safari instead of from the Home Screen.",
  "audio-capture": "No microphone was found.",
  "language-not-supported": "This phone can't recognize that language.",
};

const newKey = () => Array.from(crypto.getRandomValues(new Uint8Array(24)), (b) => "abcdefghijklmnopqrstuvwxyz0123456789"[b % 36]).join("");

/** Whether a computer can take transcripts right now. */
function reachable(state: ClientState, machine: string, only: string): boolean {
  if (state.machines.length) {
    const m = state.machines.find((x) => x.id === machine);
    return !!m && m.socket === "open" && m.desktopOnline === true && has(state, "transcripts", null, machine);
  }
  return machine === only && state.socket === "open" && state.desktopOnline === true && has(state, "transcripts");
}

export class Recorder {
  private state: RecorderState = { active: null, interim: "", paused: null, stopping: false, error: null, waiting: [] };
  private listeners = new Set<() => void>();
  private client: DesktopClient | null = null;
  private unsubscribe: (() => void) | null = null;
  private session: Speech | null = null;
  /** When the sentence being said began. */
  private heardAt: number | null = null;
  private futile = 0;
  private lang = "";
  private settle: ReturnType<typeof setTimeout> | undefined;
  private last: ReturnType<typeof setTimeout> | undefined;
  private again: ReturnType<typeof setTimeout> | undefined;
  private retry: ReturnType<typeof setTimeout> | undefined;
  private syncing = false;
  private wake: { release(): Promise<void> } | null = null;

  constructor(private env: RecorderEnv) {
    this.state.waiting = this.load();
  }

  get supported() {
    return !!this.env.speech;
  }

  getState = () => this.state;
  subscribe = (fn: () => void) => {
    this.listeners.add(fn);
    return () => void this.listeners.delete(fn);
  };

  private set(patch: Partial<RecorderState>) {
    this.state = { ...this.state, ...patch };
    for (const fn of this.listeners) fn();
  }

  // ── storage ──

  private load(): Recording[] {
    try {
      const all = JSON.parse(this.env.store?.getItem(STORE) ?? "[]") as Recording[];
      // The app was closed while it recorded: it ended with the last words.
      return all.filter((r) => r.segments.length > 0).map((r) => ({ ...r, ended: r.ended ?? r.started + r.segments[r.segments.length - 1].at }));
    } catch {
      return [];
    }
  }

  private save() {
    const all = [...(this.state.active ? [this.state.active] : []), ...this.state.waiting];
    try {
      if (all.length) this.env.store?.setItem(STORE, JSON.stringify(all));
      else this.env.store?.removeItem(STORE);
    } catch {
      /* full or private mode: it's still in memory */
    }
  }

  /** Changes a recording wherever it is by now; `null` drops it. */
  private change(key: string, patch: Partial<Recording> | null) {
    const { active, waiting } = this.state;
    if (active?.key === key) this.set({ active: patch && { ...active, ...patch } });
    else this.set({ waiting: patch ? waiting.map((r) => (r.key === key ? { ...r, ...patch } : r)) : waiting.filter((r) => r.key !== key) });
    this.save();
  }

  private find = (key: string) => (this.state.active?.key === key ? this.state.active : this.state.waiting.find((r) => r.key === key));

  // ── recording ──

  start(machine: string, lang: string) {
    if (this.state.active) return;
    if (!this.env.speech) return this.set({ error: "This browser has no speech recognition." });
    this.lang = lang;
    this.futile = 0;
    this.set({ active: { key: newKey(), machine, started: this.env.now(), segments: [], sent: 0 }, interim: "", paused: null, stopping: false, error: null });
    this.listen();
    void this.stayAwake();
  }

  private listen() {
    clearTimeout(this.again);
    if (!this.state.active || this.state.stopping || this.session || !this.env.speech) return;
    if (!this.env.visible()) return this.set({ paused: "the app is in the background" });
    const s = new this.env.speech();
    const began = this.env.now();
    let done = 0;
    let useful = false;
    s.lang = this.lang;
    s.continuous = this.env.continuous;
    s.interimResults = true;
    s.onresult = (e) => {
      if (this.session !== s) return;
      useful = true;
      this.futile = 0;
      const results = Array.from(e.results);
      const interim: string[] = [];
      results.forEach((r, i) => {
        if (i < done) return;
        if (r.isFinal) {
          this.commit(r[0].transcript);
          done = i + 1;
        } else interim.push(r[0].transcript);
      });
      const text = interim.join(" ").trim();
      if (text && this.heardAt === null) this.heardAt = this.env.now();
      if (text !== this.state.interim) {
        this.set({ interim: text });
        clearTimeout(this.settle);
        // Ending the session makes it final (`onend` starts the next one).
        if (text) this.settle = setTimeout(() => this.session === s && s.stop(), SETTLED);
      }
    };
    s.onerror = (e) => {
      if (this.session !== s) return;
      if (FATAL[e.error]) this.finish(FATAL[e.error]);
      else if (e.error === "network") this.set({ paused: "speech recognition needs the internet" });
    };
    s.onend = () => {
      if (this.session !== s) return;
      this.session = null;
      this.commit(this.state.interim);
      if (this.state.stopping) return this.finish();
      if (!useful && this.env.now() - began < 1_000 && ++this.futile >= FUTILE) return this.finish("Speech recognition keeps ending right away on this phone.");
      if (!this.env.visible()) return this.set({ paused: "the app is in the background" });
      this.again = setTimeout(() => this.listen(), useful ? 0 : 300 * (this.futile + 1));
    };
    this.session = s;
    try {
      s.start();
      if (this.state.paused) this.set({ paused: null });
    } catch (e) {
      this.session = null;
      this.finish((e as Error).message || "Speech recognition didn't start.");
    }
  }

  /** A sentence is over. */
  private commit(text: string) {
    clearTimeout(this.settle);
    const active = this.state.active;
    const at = this.heardAt ?? this.env.now();
    this.heardAt = null;
    text = text.trim();
    if (!active) return;
    if (!text) return this.state.interim ? this.set({ interim: "" }) : undefined;
    const before = active.segments[active.segments.length - 1]?.at ?? 0;
    this.set({ active: { ...active, segments: [...active.segments, { at: Math.max(before, at - active.started, 0), text }] }, interim: "" });
    this.save();
    this.soon(1_000);
  }

  /** Ends it once the last words are in. */
  stop() {
    if (!this.state.active || this.state.stopping) return;
    this.set({ stopping: true });
    if (!this.session) return this.finish();
    this.last = setTimeout(() => this.finish(), LAST_WORDS);
    this.session.stop();
  }

  private finish(error: string | null = null) {
    clearTimeout(this.last);
    clearTimeout(this.again);
    const s = this.session;
    this.session = null;
    s?.stop();
    this.commit(this.state.interim);
    void this.wake?.release().catch(() => {});
    this.wake = null;
    const active = this.state.active;
    if (!active) return;
    const kept = active.segments.length > 0;
    this.set({
      active: null, interim: "", paused: null, stopping: false,
      error: error ?? (kept ? null : "Nothing was heard, so there's no transcript."),
      waiting: kept ? [{ ...active, ended: this.env.now() }, ...this.state.waiting] : this.state.waiting,
    });
    this.save();
    void this.sync();
  }

  clearError() {
    if (this.state.error) this.set({ error: null });
  }

  /** The app went to the background, or came back. */
  visibility() {
    if (!this.state.active || this.state.stopping) return;
    if (this.env.visible()) {
      this.listen();
      void this.stayAwake();
    } else if (this.session) {
      this.set({ paused: "the app is in the background" });
      this.session.stop();
    }
  }

  private async stayAwake() {
    try {
      const lock = await (navigator as unknown as { wakeLock?: { request(kind: "screen"): Promise<{ release(): Promise<void> }> } }).wakeLock?.request("screen");
      if (!lock) return;
      if (this.state.active) this.wake = lock;
      else await lock.release();
    } catch {
      /* the screen may turn off then; the page says to keep it on */
    }
  }

  // ── sending ──

  /** The client that sends; a new one replaces it when pairings change. */
  attach(client: DesktopClient) {
    this.unsubscribe?.();
    this.client = client;
    this.unsubscribe = client.subscribe(() => this.pending().length > 0 && !this.retry && this.soon(500));
    void this.sync();
  }

  private pending = () => [...(this.state.active ? [this.state.active] : []), ...this.state.waiting].filter((r) => r.ended !== undefined || r.sent < r.segments.length);

  private soon(ms: number) {
    this.retry ??= setTimeout(() => {
      this.retry = undefined;
      void this.sync();
    }, ms);
  }

  /** Sends what the computers don't have yet. */
  async sync() {
    const client = this.client;
    if (this.syncing || !client) return;
    this.syncing = true;
    let failed = false;
    try {
      for (const { key } of this.pending())
        try {
          await this.send(client, key);
        } catch (e) {
          failed = true;
          if (this.find(key)) this.change(key, { error: (e as Error).message });
        }
    } finally {
      this.syncing = false;
    }
    if (failed) this.soon(10_000);
  }

  private async send(client: DesktopClient, key: string) {
    // Bounded: a computer that loses pieces again and again isn't asked forever.
    for (let tries = 0; tries < 1_000; tries++) {
      const r = this.find(key);
      if (!r || !reachable(client.getState(), r.machine, this.env.only())) return;
      const segments = r.segments.slice(r.sent, r.sent + BATCH);
      const all = r.sent + segments.length === r.segments.length;
      if (!segments.length && r.ended === undefined) return;
      const reply = await client.request({ t: "transcripts.call", op: "add", key, started: r.started, from: r.sent, segments, ...(all && r.ended !== undefined && { ended: r.ended }) }, r.machine);
      if (reply.t !== "ack" || !reply.ok) throw new Error((reply.t === "ack" && reply.error) || "The computer refused");
      const { have, gone } = reply.value as { have: number; gone?: boolean };
      if (gone) {
        // Deleted there: not to be brought back.
        if (this.state.active?.key === key) {
          this.finish("The transcript was deleted on the computer.");
        }
        return this.change(key, null);
      }
      if (all && r.ended !== undefined && have >= r.segments.length) return this.change(key, null);
      if (have <= r.sent && segments.length && tries > 3) throw new Error("The computer doesn't take the transcript");
      this.change(key, { sent: Math.min(have, r.segments.length), error: undefined });
    }
  }

  /** Drops one that can't be sent (its computer isn't paired anymore). */
  discard(key: string) {
    if (this.state.waiting.some((r) => r.key === key)) this.change(key, null);
  }
}

const g = globalThis as unknown as { SpeechRecognition?: SpeechCtor; webkitSpeechRecognition?: SpeechCtor };
let only = () => "";
/** Who the single paired computer is (App tells). */
export const setOnlyMachine = (fn: () => string) => void (only = fn);

export const recorder = new Recorder({
  speech: g.SpeechRecognition ?? g.webkitSpeechRecognition,
  store: typeof localStorage === "undefined" ? null : localStorage,
  now: () => Date.now(),
  visible: () => typeof document === "undefined" || document.visibilityState === "visible",
  continuous: typeof navigator === "undefined" || !/Android/.test(navigator.userAgent),
  only: () => only(),
});
if (typeof document !== "undefined") document.addEventListener("visibilitychange", () => recorder.visibility());

export const useRecorder = () => useSyncExternalStore(recorder.subscribe, recorder.getState);
