import { BaseClient } from "./client";
import { b64uDecode, b64uEncode } from "./b64";
import { CAP, pack, readsCompact, unpack } from "./compact";
import { deriveKeys, openBytes, seal, sealBytes, type Keys } from "./crypto";
import { markServer, relayOrigin, type Pairing } from "./pairing";
import type { DesktopMsg, PhoneMsg, Presence } from "./protocol";

const REQUEST_TIMEOUT = 20_000;
/** Those that ask a cloud provider, and a clone on a server. */
const CLOUD_TIMEOUT = 60_000;
const CLONE_TIMEOUT = 600_000;
const timeoutOf = (msg: PhoneMsg) => (msg.t !== "cloud.call" ? REQUEST_TIMEOUT : msg.op === "clone" ? CLONE_TIMEOUT : CLOUD_TIMEOUT);
const MAX_BACKOFF = 30_000;
/** How often the open app re-reads the desktop's panes, healing anything lost on the way. */
const RESYNC_EVERY = 20_000;
/** A socket that said nothing for this long is asked whether it's still there… */
const PING_AFTER = 15_000;
/** …and is replaced when it doesn't answer in this time; sooner when the app comes back to the front. */
const PATIENCE = 15_000;
const PATIENCE_BACK = 5_000;

interface Pending {
  resolve: (m: DesktopMsg) => void;
  reject: (e: Error) => void;
  timer: ReturnType<typeof setTimeout>;
}

/** Phone side of the relay: one encrypted WebSocket to one paired desktop. */
export class RelayClient extends BaseClient {
  readonly name: string;
  private keys: Promise<Keys>;
  private ws: WebSocket | null = null;
  private pending = new Map<string, Pending>();
  private seq = 0;
  private attempts = 0;
  private retry: ReturnType<typeof setTimeout> | null = null;
  private closed = false;
  private keepalive: ReturnType<typeof setInterval> | null = null;
  private heardAt = 0;
  /** Waits for the answer to a ping. */
  private asked: ReturnType<typeof setTimeout> | null = null;
  /** The relay takes binary frames. */
  private binary = false;
  /** The desktop's last message was in the compact form, or it said it reads that. */
  private compact = false;
  /** Frames are decrypted one after another: in parallel, a later one could land first. */
  private frames: Promise<void> = Promise.resolve();
  private resync: ReturnType<typeof setInterval> | null = null;

  constructor(private pairing: Pairing) {
    super();
    this.name = pairing.name;
    this.keys = deriveKeys(pairing.key);
    document.addEventListener("visibilitychange", this.onVisible);
    window.addEventListener("online", this.onVisible);
    void this.connect();
    this.resync = setInterval(() => {
      if (document.visibilityState === "visible" && this.state.socket === "open" && this.state.desktopOnline) this.request({ t: "panes.get" }).catch(() => {});
    }, RESYNC_EVERY);
  }

  protected onServer(server: boolean) {
    markServer(this.pairing.deviceId, server);
  }

  private onVisible = () => {
    if (document.visibilityState !== "visible") return;
    if (this.state.socket === "closed") this.reconnect();
    else if (this.state.socket === "open") {
      // Back from background, or on another network: the socket may be dead without knowing it.
      if (this.ws) this.ask(this.ws, PATIENCE_BACK);
      // Statuses may have moved while we were frozen.
      if (this.state.desktopOnline) this.request({ t: "panes.get" }).catch(() => {});
    }
  };

  private async connect() {
    if (this.closed) return;
    this.set({ socket: "connecting" });
    let keys: Keys;
    try {
      keys = await this.keys;
    } catch (e) {
      this.set({ socket: "closed", error: (e as Error).message });
      return;
    }
    const base = relayOrigin(this.pairing).replace(/^http/, "ws").replace(/\/$/, "");
    const ws = new WebSocket(`${base}/r/${this.pairing.roomId}?role=phone&auth=${keys.authToken}`);
    ws.binaryType = "arraybuffer";
    this.ws = ws;
    this.binary = this.compact = false;
    ws.onopen = () => {
      if (this.ws !== ws) return;
      this.attempts = 0;
      this.set({ socket: "open", error: null });
      this.startKeepalive(ws);
      // No hello here: the relay sends presence on connect, and that triggers it.
    };
    ws.onmessage = (ev) => {
      if (this.ws !== ws) return;
      this.heard();
      const data: string | ArrayBuffer = ev.data;
      if (data === "pong") return;
      this.frames = this.frames.then(() => (this.ws === ws ? this.onFrame(data, keys) : undefined)).catch(() => {});
    };
    ws.onclose = (ev) => {
      if (this.ws !== ws) return;
      this.ws = null;
      this.stopKeepalive();
      this.failPending("connection lost");
      // Relay closes 4001 on revoke; an HTTP 403 shows as 1006, so hint after repeated failures.
      const err = this.attempts >= 3 ? "Can't reach the relay. Retrying…" : this.state.error;
      this.set({ socket: "closed", desktopOnline: null, error: ev.code === 4001 || ev.code === 1008 ? "This pairing was revoked on the desktop." : err });
      if (ev.code !== 4001 && ev.code !== 1008) this.schedule();
    };
  }

  /** Relay answers `ping` with `pong`; a silent socket (phone slept, NAT dropped) gets recycled. */
  private startKeepalive(ws: WebSocket) {
    this.stopKeepalive();
    this.heard();
    this.keepalive = setInterval(() => {
      if (Date.now() - this.heardAt >= PING_AFTER) this.ask(ws, PATIENCE);
    }, 5_000);
  }

  private heard() {
    this.heardAt = Date.now();
    if (this.asked) clearTimeout(this.asked);
    this.asked = null;
  }

  private ask(ws: WebSocket, patience: number) {
    if (ws.readyState !== WebSocket.OPEN) return;
    // One ping at a time; a shorter patience counts.
    if (!this.asked) ws.send("ping");
    else if (patience >= PATIENCE) return;
    else clearTimeout(this.asked);
    this.expectAnswer(ws, patience);
  }

  private expectAnswer(ws: WebSocket, patience: number) {
    const waiting = ws.bufferedAmount;
    this.asked = setTimeout(() => {
      this.asked = null;
      if (this.ws !== ws) return;
      // An upload is still leaving, and the ping behind it.
      if (ws.bufferedAmount < waiting) this.expectAnswer(ws, patience);
      else this.reconnect();
    }, patience);
  }

  private stopKeepalive() {
    if (this.keepalive) clearInterval(this.keepalive);
    if (this.asked) clearTimeout(this.asked);
    this.keepalive = this.asked = null;
  }

  /** A message as a frame the desktop and the relay take. */
  private async frame(msg: object): Promise<string | Uint8Array<ArrayBuffer>> {
    const { encKey } = await this.keys;
    // `caps`: what we read. A desktop from before ignores it.
    if (!this.compact) return seal(encKey, readsCompact ? { ...msg, caps: [CAP] } : msg);
    const sealed = await sealBytes(encKey, await pack(msg));
    return this.binary ? sealed : b64uEncode(sealed);
  }

  /** A desktop's message, noting how it came; null when it isn't ours. */
  private async open(data: string | ArrayBuffer, keys: Keys): Promise<DesktopMsg | null> {
    try {
      const plain = await openBytes(keys.encKey, typeof data === "string" ? b64uDecode(data) : new Uint8Array(data));
      if (!plain) return null;
      const json = plain[0] === 0x7b; // "{"
      const msg = (json ? JSON.parse(new TextDecoder().decode(plain)) : await unpack(plain)) as DesktopMsg;
      // Each time anew: another version may have taken the desktop's place.
      this.compact = readsCompact && (!json || (msg.t === "welcome" && !!msg.caps?.includes(CAP)));
      return msg;
    } catch {
      return null;
    }
  }

  private schedule() {
    if (this.closed || this.retry) return;
    const delay = Math.min(MAX_BACKOFF, 1000 * 2 ** this.attempts) * (0.75 + Math.random() * 0.5);
    this.attempts++;
    this.set({ retryAt: Date.now() + delay });
    this.retry = setTimeout(() => {
      this.retry = null;
      this.set({ retryAt: null });
      void this.connect();
    }, delay);
  }

  private async onFrame(data: string | ArrayBuffer, keys: Keys) {
    if (typeof data === "string" && data.startsWith("{")) {
      let ctl: Presence;
      try {
        ctl = JSON.parse(data);
      } catch {
        return;
      }
      if (ctl.t !== "presence") return;
      this.binary = !!ctl.bin;
      if (!ctl.desktop) this.compact = false;
      const was = this.state.desktopOnline;
      this.set({ desktopOnline: ctl.desktop });
      // Desktop (re)joined: our earlier hello went nowhere.
      if (ctl.desktop && was !== true) void this.hello();
      return;
    }
    const msg = await this.open(data, keys);
    if (!msg || typeof msg.t !== "string") return;
    this.apply(msg);
    const id = "id" in msg ? msg.id : undefined;
    const p = id ? this.pending.get(id) : undefined;
    if (p && id) {
      this.pending.delete(id);
      clearTimeout(p.timer);
      if (msg.t === "error") p.reject(new Error(msg.error));
      else if (msg.t === "ack" && !msg.ok) p.reject(new Error(msg.error || "Desktop refused"));
      else p.resolve(msg);
    }
  }

  private async hello() {
    try {
      await this.request({ t: "hello", device: this.pairing.deviceId, ua: navigator.userAgent });
    } catch {
      /* desktop offline; presence will retrigger */
    }
  }

  async request(msg: PhoneMsg): Promise<DesktopMsg> {
    const ws = this.ws;
    if (!ws || ws.readyState !== WebSocket.OPEN) throw new Error("Not connected");
    if (this.state.desktopOnline === false) throw new Error("Desktop is offline");
    const id = `${Date.now().toString(36)}-${++this.seq}`;
    const frame = await this.frame({ ...msg, id });
    return new Promise<DesktopMsg>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new Error("Desktop didn't answer"));
      }, timeoutOf(msg));
      this.pending.set(id, { resolve, reject, timer });
      ws.send(frame);
    });
  }

  /** Fired messages go out in order (a click's press before its release). */
  private outbox: Promise<void> = Promise.resolve();

  fire(msg: PhoneMsg) {
    const ws = this.ws;
    if (!ws || ws.readyState !== WebSocket.OPEN || this.state.desktopOnline === false) return;
    this.outbox = this.outbox
      .then(async () => {
        const frame = await this.frame(msg);
        if (ws.readyState === WebSocket.OPEN) ws.send(frame);
      })
      .catch(() => {});
  }

  private failPending(reason: string) {
    for (const p of this.pending.values()) {
      clearTimeout(p.timer);
      p.reject(new Error(reason));
    }
    this.pending.clear();
  }

  reconnect() {
    this.stopKeepalive();
    if (this.retry) clearTimeout(this.retry);
    this.retry = null;
    this.attempts = 0;
    const ws = this.ws;
    this.ws = null;
    ws?.close();
    void this.connect();
  }

  close() {
    this.closed = true;
    this.stopKeepalive();
    if (this.resync) clearInterval(this.resync);
    if (this.retry) clearTimeout(this.retry);
    document.removeEventListener("visibilitychange", this.onVisible);
    window.removeEventListener("online", this.onVisible);
    this.failPending("closed");
    const ws = this.ws;
    this.ws = null;
    ws?.close();
  }
}
