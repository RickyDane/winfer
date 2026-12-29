import { exports } from "cloudflare:workers";
import { describe, expect, it } from "vitest";
import { installerUrl } from "../src/index";

const b64 = (n: number, fill: number) =>
  btoa(String.fromCharCode(...new Uint8Array(n).fill(fill)))
    .replace(/\+/g, "-")
    .replace(/\//g, "_")
    .replace(/=+$/, "");

let roomSeq = 0;
const newRoom = () => b64(16, ++roomSeq);
const AUTH = b64(32, 7);
const WRONG = b64(32, 8);

interface Client {
  ws: WebSocket;
  frames: string[];
  next(pred?: (f: string) => boolean): Promise<string>;
}

async function connect(room: string, role: string, auth = AUTH): Promise<Client> {
  const res = await exports.default.fetch(`http://relay/r/${room}?role=${role}&auth=${auth}`, {
    headers: { Upgrade: "websocket" },
  });
  const ws = res.webSocket;
  if (!ws) throw new Error(`no websocket: ${res.status}`);
  ws.binaryType = "arraybuffer";
  ws.accept();
  const frames: string[] = [];
  const waiters: Array<() => void> = [];
  ws.addEventListener("message", (e) => {
    frames.push(typeof e.data === "string" ? e.data : `bytes:${[...new Uint8Array(e.data as ArrayBuffer)]}`);
    waiters.splice(0).forEach((w) => w());
  });
  let cursor = 0;
  const next = async (pred: (f: string) => boolean = () => true) => {
    for (;;) {
      while (cursor < frames.length) {
        const f = frames[cursor++];
        if (pred(f)) return f;
      }
      await new Promise<void>((resolve, reject) => {
        const t = setTimeout(() => reject(new Error("timeout")), 2000);
        waiters.push(() => {
          clearTimeout(t);
          resolve();
        });
      });
    }
  };
  return { ws, frames, next };
}

const isData = (f: string) => !f.startsWith("{");
const isPresence = (f: string) => f.startsWith("{");

describe("relay", () => {
  it("leads to the installers on GitHub, by channel or version", async () => {
    const winfer = "https://github.com/RickyDane/winfer/releases";
    const os = "https://github.com/RickyDane/WinferOS/releases";
    expect(installerUrl("/install.sh")).toBe(`${winfer}/latest/download/install.sh`);
    expect(installerUrl("/os/install.sh")).toBe(`${os}/latest/download/install.sh`);
    expect(installerUrl("/os/nebula/install.sh")).toBe(`${os}/download/nebula/install.sh`);
    expect(installerUrl("/os/v2.0/install.sh")).toBe(`${os}/download/v2.0/install.sh`);
    for (const not of ["/nebula/install.sh", "/os/../x/install.sh", "/os/beta/install.sh", "/os/v2.0/x/install.sh", "/os/v/install.sh", "/v0.1.113/install.sh"]) {
      expect(installerUrl(not), not).toBeUndefined();
    }
    const res = await exports.default.fetch("http://relay/os/install.sh", { redirect: "manual" });
    expect([res.status, res.headers.get("location"), res.headers.get("cache-control")]).toEqual([302, `${os}/latest/download/install.sh`, "no-store"]);
    const wrong = await exports.default.fetch("http://relay/os/beta/install.sh");
    expect(wrong.status).toBe(404);
    expect(await wrong.text()).toContain("exit 1");
  });

  it("rejects malformed room/auth", async () => {
    const res = await exports.default.fetch(`http://relay/r/short?role=phone&auth=${AUTH}`, {
      headers: { Upgrade: "websocket" },
    });
    expect(res.status).toBe(400);
  });

  it("forwards desktop ⇄ phone, never echoes to sender", async () => {
    const room = newRoom();
    const desktop = await connect(room, "desktop");
    const phone = await connect(room, "phone");

    const presence = JSON.parse(await phone.next(isPresence));
    expect(presence).toEqual({ t: "presence", desktop: true, phones: 1, bin: true });

    phone.ws.send("cGhvbmU");
    expect(await desktop.next(isData)).toBe("cGhvbmU");

    desktop.ws.send("ZGVza3RvcA");
    expect(await phone.next(isData)).toBe("ZGVza3RvcA");

    // Neither side got its own frame back.
    expect(phone.frames.filter(isData)).toEqual(["ZGVza3RvcA"]);
    expect(desktop.frames.filter(isData)).toEqual(["cGhvbmU"]);
  });

  it("rejects a wrong auth token once claimed", async () => {
    const room = newRoom();
    await connect(room, "desktop");
    await expect(connect(room, "phone", WRONG)).rejects.toThrow(/403/);
  });

  it("drops client-sent control frames", async () => {
    const room = newRoom();
    const desktop = await connect(room, "desktop");
    const phone = await connect(room, "phone");
    phone.ws.send('{"t":"presence","desktop":false}');
    phone.ws.send("b2s");
    expect(await desktop.next(isData)).toBe("b2s");
  });

  it("replaces an older desktop connection", async () => {
    const room = newRoom();
    const first = await connect(room, "desktop");
    const closed = new Promise<number>((r) => first.ws.addEventListener("close", (e) => r(e.code)));
    const second = await connect(room, "desktop");
    expect(await closed).toBe(4000);
    const phone = await connect(room, "phone");
    phone.ws.send("aGk");
    expect(await second.next(isData)).toBe("aGk");
  });

  it("DELETE wipes the room so a new key can claim it", async () => {
    const room = newRoom();
    const phone = await connect(room, "phone");
    const closed = new Promise<number>((r) => phone.ws.addEventListener("close", (e) => r(e.code)));

    const bad = await exports.default.fetch(`http://relay/r/${room}?auth=${WRONG}`, { method: "DELETE" });
    expect(bad.status).toBe(403);
    const ok = await exports.default.fetch(`http://relay/r/${room}?auth=${AUTH}`, { method: "DELETE" });
    expect(ok.status).toBe(200);
    expect(await closed).toBe(4001);

    await expect(connect(room, "desktop", WRONG)).resolves.toBeTruthy();
  });

  it("serves the PWA for non-relay paths", async () => {
    const res = await exports.default.fetch("http://relay/");
    expect(res.status).not.toBe(426);
  });
});

describe("relay peer rooms (Winfer Connect)", () => {
  const INST_A = b64(16, 0xa1);
  const INST_B = b64(16, 0xb2);
  const INST_C = b64(16, 0xc3);
  const peer = (room: string, inst: string) => connect(room, `peer&inst=${inst}`);

  it("passes binary frames on between peers, up to 1 MiB", async () => {
    const room = newRoom();
    const a = await peer(room, INST_A);
    const b = await peer(room, INST_B);
    // 123 is "{": only text can be a control frame.
    a.ws.send(new Uint8Array([123, 0, 255]));
    expect(await b.next(isData)).toBe("bytes:123,0,255");
    expect(a.frames.filter(isData)).toEqual([]);
    const closed = new Promise<number>((r) => a.ws.addEventListener("close", (e) => r(e.code)));
    a.ws.send(new Uint8Array((1 << 20) + 1));
    expect(await closed).toBe(1009);
  });

  it("passes binary frames on between a desktop and its phones, too", async () => {
    const room = newRoom();
    const desktop = await connect(room, "desktop");
    const phones = [await connect(room, "phone"), await connect(room, "phone")];
    desktop.ws.send(new Uint8Array([1, 2]));
    for (const p of phones) expect(await p.next(isData)).toBe("bytes:1,2");
    phones[0].ws.send(new Uint8Array([3]));
    expect(await desktop.next(isData)).toBe("bytes:3");
    expect(phones[1].frames.filter(isData)).toEqual(["bytes:1,2"]);
  });

  it("forwards between the two peers, never echoes", async () => {
    const room = newRoom();
    const a = await peer(room, INST_A);
    const b = await peer(room, INST_B);
    expect(JSON.parse(await b.next(isPresence))).toEqual({ t: "presence", peers: 2, bin: true });
    a.ws.send("YQ");
    expect(await b.next(isData)).toBe("YQ");
    b.ws.send("Yg");
    expect(await a.next(isData)).toBe("Yg");
    expect(a.frames.filter(isData)).toEqual(["Yg"]);
    expect(b.frames.filter(isData)).toEqual(["YQ"]);
  });

  it("requires a valid instance id", async () => {
    await expect(connect(newRoom(), "peer")).rejects.toThrow(/400/);
    await expect(connect(newRoom(), "peer&inst=short")).rejects.toThrow(/400/);
  });

  it("a reconnecting instance replaces its own socket", async () => {
    const room = newRoom();
    const first = await peer(room, INST_A);
    const closed = new Promise<number>((r) => first.ws.addEventListener("close", (e) => r(e.code)));
    const b = await peer(room, INST_B);
    const second = await peer(room, INST_A);
    expect(await closed).toBe(4000);
    b.ws.send("aGk");
    expect(await second.next(isData)).toBe("aGk");
  });

  it("refuses a third instance", async () => {
    const room = newRoom();
    await peer(room, INST_A);
    await peer(room, INST_B);
    await expect(peer(room, INST_C)).rejects.toThrow(/429/);
  });

  it("keeps mobile and peer rooms apart", async () => {
    const mobile = newRoom();
    await connect(mobile, "desktop");
    await expect(peer(mobile, INST_A)).rejects.toThrow(/409/);
    const peers = newRoom();
    await peer(peers, INST_A);
    await expect(connect(peers, "phone")).rejects.toThrow(/409/);
  });
});
