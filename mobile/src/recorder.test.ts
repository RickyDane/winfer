import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { initialState, type DesktopClient } from "./client";
import type { DesktopMsg, PhoneMsg, TranscriptSegment } from "./protocol";
import { Recorder, type RecorderEnv, type Speech } from "./recorder";

class FakeSpeech implements Speech {
  static all: FakeSpeech[] = [];
  onresult: Speech["onresult"] = null;
  onerror: Speech["onerror"] = null;
  onend: Speech["onend"] = null;
  continuous = false;
  interimResults = false;
  lang = "";
  constructor() {
    FakeSpeech.all.push(this);
  }
  start() {}
  stop() {
    this.onend?.();
  }
  hear(...results: [text: string, final: boolean][]) {
    this.onresult?.({ results: results.map(([transcript, isFinal]) => ({ isFinal, 0: { transcript } })) });
  }
}
const now = () => FakeSpeech.all[FakeSpeech.all.length - 1];

/** A computer that keeps what it's sent, like the desktop does. */
class FakeComputer {
  up = true;
  loseAnswer = false;
  gone = false;
  got: TranscriptSegment[] = [];
  ended: number | undefined;
  subs = new Set<() => void>();
  client = {
    getState: () => ({ ...initialState(), socket: "open", desktopOnline: this.up, welcome: { desktop: "M", version: "1", vapidPublicKey: "", features: ["transcripts"] } }),
    subscribe: (fn: () => void) => (this.subs.add(fn), () => void this.subs.delete(fn)),
    request: async (msg: PhoneMsg): Promise<DesktopMsg> => {
      const m = msg as unknown as { from: number; segments: TranscriptSegment[]; ended?: number };
      if (this.gone) return { t: "ack", id: "1", ok: true, value: { have: 0, gone: true } };
      if (m.from <= this.got.length) this.got.push(...m.segments.slice(this.got.length - m.from));
      if (m.ended !== undefined) this.ended = m.ended;
      if (this.loseAnswer) {
        this.loseAnswer = false;
        throw new Error("Desktop didn't answer");
      }
      return { t: "ack", id: "1", ok: true, value: { have: this.got.length } };
    },
  } as unknown as DesktopClient;
}

let store: Map<string, string>;
let visible: boolean;
const env = (over: Partial<RecorderEnv> = {}): RecorderEnv => ({
  speech: FakeSpeech,
  store: { getItem: (k) => store.get(k) ?? null, setItem: (k, v) => void store.set(k, v), removeItem: (k) => void store.delete(k) },
  now: () => Date.now(),
  visible: () => visible,
  continuous: true,
  only: () => "mac",
  ...over,
});

beforeEach(() => {
  vi.useFakeTimers({ now: 1_000_000 });
  store = new Map();
  visible = true;
  FakeSpeech.all = [];
});
afterEach(() => void vi.useRealTimers());

describe("recording on the phone", () => {
  it("sends each sentence with its time, and the end", async () => {
    const mac = new FakeComputer();
    const r = new Recorder(env());
    r.attach(mac.client);
    r.start("mac", "en-US");
    vi.advanceTimersByTime(2_000);
    now().hear(["we ship", false]);
    expect(r.getState().interim).toBe("we ship");
    vi.advanceTimersByTime(1_000);
    now().hear(["We ship on Friday.", true], ["and", false]);
    await vi.advanceTimersByTimeAsync(1_100);
    expect(mac.got).toEqual([{ at: 2_000, text: "We ship on Friday." }]);
    r.stop();
    await vi.advanceTimersByTimeAsync(0);
    // The word it was stopped in counts.
    expect(mac.got.map((s) => s.text)).toEqual(["We ship on Friday.", "and"]);
    expect(mac.ended).toBe(1_004_100);
    expect(r.getState()).toMatchObject({ active: null, waiting: [], error: null });
    expect(store.size).toBe(0);
  });

  it("listens on when the browser ends a session, and makes unfinished text a sentence", async () => {
    const r = new Recorder(env());
    r.start("mac", "de-DE");
    now().hear(["erster Satz", false]);
    await vi.advanceTimersByTimeAsync(2_600);
    expect(r.getState().active?.segments.map((s) => s.text)).toEqual(["erster Satz"]);
    expect(FakeSpeech.all.length).toBe(2);
    expect(now().lang).toBe("de-DE");
    now().hear(["zweiter", true]);
    // Late news from the first session changes nothing.
    FakeSpeech.all[0].hear(["erster Satz", true]);
    expect(r.getState().active?.segments.length).toBe(2);
  });

  it("keeps it while the computer is away or an answer is lost, without doubling anything", async () => {
    const mac = new FakeComputer();
    mac.up = false;
    const r = new Recorder(env());
    r.attach(mac.client);
    r.start("mac", "en-US");
    now().hear(["one", true]);
    now().hear(["one", true], ["two", true]);
    r.stop();
    await vi.advanceTimersByTimeAsync(20_000);
    expect(mac.got).toEqual([]);
    // The app was closed meanwhile.
    const again = new Recorder(env());
    expect(again.getState().waiting).toHaveLength(1);
    mac.up = true;
    mac.loseAnswer = true;
    again.attach(mac.client);
    await vi.advanceTimersByTimeAsync(0);
    expect(again.getState().waiting[0].error).toBe("Desktop didn't answer");
    await vi.advanceTimersByTimeAsync(11_000);
    expect(mac.got.map((s) => s.text)).toEqual(["one", "two"]);
    expect(again.getState().waiting).toEqual([]);
  });

  it("isn't sent to another computer", async () => {
    const other = new FakeComputer();
    const r = new Recorder(env({ only: () => "other" }));
    r.attach(other.client);
    r.start("mac", "en-US");
    now().hear(["secret", true]);
    r.stop();
    await vi.advanceTimersByTimeAsync(30_000);
    expect(other.got).toEqual([]);
    r.discard(r.getState().waiting[0].key);
    expect(store.size).toBe(0);
  });

  it("pauses in the background and goes on in front", async () => {
    const r = new Recorder(env());
    r.start("mac", "en-US");
    visible = false;
    r.visibility();
    expect(r.getState().paused).toMatch(/background/);
    await vi.advanceTimersByTimeAsync(5_000);
    expect(FakeSpeech.all.length).toBe(1);
    visible = true;
    r.visibility();
    expect(FakeSpeech.all.length).toBe(2);
    expect(r.getState().paused).toBeNull();
  });

  it("says why it can't: no permission, nothing heard, deleted on the computer", async () => {
    const r = new Recorder(env());
    r.start("mac", "en-US");
    now().onerror?.({ error: "not-allowed" });
    expect(r.getState()).toMatchObject({ active: null, waiting: [] });
    expect(r.getState().error).toMatch(/allowed/);
    r.start("mac", "en-US");
    r.stop();
    expect(r.getState().error).toMatch(/Nothing was heard/);

    const mac = new FakeComputer();
    mac.gone = true;
    r.attach(mac.client);
    r.start("mac", "en-US");
    now().hear(["x", true]);
    await vi.advanceTimersByTimeAsync(1_100);
    expect(r.getState()).toMatchObject({ active: null, waiting: [] });
    expect(r.getState().error).toMatch(/deleted/);
  });
});
