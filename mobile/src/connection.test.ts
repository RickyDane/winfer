import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { b64uDecode, b64uEncode, utf8 } from "./b64";
import { pack, unpack } from "./compact";
import { RelayClient } from "./connection";
import { deriveKeys, openBytes, sealBytes } from "./crypto";
import type { Pairing } from "./pairing";

const KEY = b64uEncode(new Uint8Array(32).fill(1));
const sockets: Socket[] = [];

class Socket {
  static OPEN = 1;
  readyState = 1;
  bufferedAmount = 0;
  sent: Array<string | Uint8Array<ArrayBuffer>> = [];
  onopen?: () => void;
  onmessage?: (ev: { data: unknown }) => void;
  onclose?: (ev: { code: number }) => void;
  constructor() {
    sockets.push(this);
  }
  send(data: string | Uint8Array<ArrayBuffer>) {
    this.sent.push(data);
  }
  close() {
    this.readyState = 3;
  }
  frames = () => this.sent.filter((f) => f !== "ping");
}

/** Lets the crypto and streams, which don't use the faked timers, get on. */
const until = async (what: () => unknown) => {
  for (let i = 0; i < 500 && !what(); i++) await new Promise((r) => setImmediate(r));
  expect(what()).toBeTruthy();
};

let visible: () => void;
beforeEach(() => {
  sockets.length = 0;
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "setInterval", "clearInterval", "Date"] });
  vi.stubGlobal("WebSocket", Socket);
  vi.stubGlobal("document", { visibilityState: "visible", addEventListener: (_: string, fn: () => void) => (visible = fn), removeEventListener: () => {} });
  vi.stubGlobal("window", { addEventListener: () => {}, removeEventListener: () => {} });
  vi.stubGlobal("location", { origin: "https://relay.example" });
  const kept = new Map<string, string>();
  vi.stubGlobal("localStorage", { getItem: (k: string) => kept.get(k) ?? null, setItem: (k: string, v: string) => void kept.set(k, v), removeItem: (k: string) => void kept.delete(k) });
});
afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

async function connected(presence: object) {
  const client = new RelayClient({ roomId: "R", key: KEY, deviceId: "D", name: "Mac", origin: "https://relay.example" } as Pairing);
  await until(() => sockets.length === 1);
  const ws = sockets[0];
  ws.onopen!();
  ws.onmessage!({ data: JSON.stringify({ t: "presence", desktop: true, phones: 1, ...presence }) });
  await until(() => ws.frames().length === 1);
  const { encKey } = await deriveKeys(KEY);
  const plain = async (f: string | Uint8Array<ArrayBuffer>) => (await openBytes(encKey, typeof f === "string" ? b64uDecode(f) : f))!;
  const json = async (f: string | Uint8Array<ArrayBuffer>) => JSON.parse(new TextDecoder().decode(await plain(f)));
  const hello = await json(ws.frames()[0]);
  expect(hello).toMatchObject({ t: "hello", device: "D", caps: ["compact"] });
  const welcome = { t: "welcome", id: hello.id, desktop: "Mac", version: "1", vapidPublicKey: "" };
  const seal = async (msg: object) => b64uEncode(await sealBytes(encKey, utf8(JSON.stringify(msg))));
  return { client, ws, plain, json, seal, welcome, encKey };
}

describe("relay client", () => {
  it("writes the compact form once the desktop reads it, binary where the relay takes that", async () => {
    for (const bin of [true, false]) {
      sockets.length = 0;
      const { client, ws, plain, json, seal, welcome, encKey } = await connected({ bin });
      const packed = await sealBytes(encKey, await pack({ ...welcome, caps: ["compact"] }));
      ws.onmessage!({ data: bin ? packed.buffer : b64uEncode(packed) });
      await until(() => client.getState().welcome);
      client.fire({ t: "panes.get" });
      await until(() => ws.frames().length === 2);
      expect(typeof ws.frames()[1]).toBe(bin ? "object" : "string");
      expect(await unpack(await plain(ws.frames()[1]))).toEqual({ t: "panes.get" });
      // Another version takes the desktop's place without a word: it writes the old form.
      ws.onmessage!({ data: await seal({ t: "panes", panes: [], defaultProvider: "x" }) });
      await until(() => client.getState().defaultProvider === "x");
      client.fire({ t: "panes.get" });
      await until(() => ws.frames().length === 3);
      expect(await json(ws.frames()[2])).toEqual({ t: "panes.get", caps: ["compact"] });
      client.close();
    }
  });

  it("stays with the old form for an older desktop", async () => {
    const { client, ws, json, seal, welcome } = await connected({ bin: true });
    ws.onmessage!({ data: await seal(welcome) });
    await until(() => client.getState().welcome);
    client.fire({ t: "panes.get" });
    await until(() => ws.frames().length === 2);
    expect(await json(ws.frames()[1])).toMatchObject({ t: "panes.get" });
    client.close();
  });

  it("replaces a socket that went silent, not one that's busy or answers", async () => {
    const { client, ws } = await connected({});
    const pings = () => ws.sent.filter((f) => f === "ping").length;
    vi.advanceTimersByTime(15_000);
    expect(pings()).toBe(1);
    ws.onmessage!({ data: "pong" });
    vi.advanceTimersByTime(14_000);
    expect([pings(), sockets.length]).toEqual([1, 1]);
    // An upload is leaving slowly.
    ws.bufferedAmount = 1000;
    vi.advanceTimersByTime(6_000);
    expect(pings()).toBe(2);
    ws.bufferedAmount = 500;
    vi.advanceTimersByTime(15_000);
    expect(ws.readyState).toBe(1);
    vi.advanceTimersByTime(15_000);
    expect(ws.readyState).toBe(3);
    await until(() => sockets.length === 2);
    client.close();
  });

  it("asks at once when the app comes back", async () => {
    const { client, ws } = await connected({});
    visible();
    expect(ws.sent).toContain("ping");
    vi.advanceTimersByTime(5_000);
    await until(() => sockets.length === 2);
    client.close();
  });
});
