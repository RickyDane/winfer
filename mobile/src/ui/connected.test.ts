import { describe, expect, it } from "vitest";
import { MockClient } from "../mock";
import type { ConnectedMachine } from "../protocol";
import { about, merge, size } from "./connected";

const m = (id: string, more: Partial<ConnectedMachine> = {}): ConnectedMachine => ({ id, name: id, server: false, online: true, via: "relay", rttMs: 9, lastSeen: 1, ...more });

describe("connected machines", () => {
  it("lists each once, online first, from the computer that knows most", () => {
    const all = merge([
      { host: "server", on: true, items: [m("b", { online: false }), m("a")] },
      { host: "laptop", on: true, items: [m("b", { system: "Linux" }), m("a", { online: false, system: "macOS" }), m("c", { online: false })] },
    ]);
    expect(all.map((x) => [x.id, x.online, x.system, x.hosts])).toEqual([
      ["a", true, undefined, ["server", "laptop"]],
      ["b", true, "Linux", ["server", "laptop"]],
      ["c", false, undefined, ["laptop"]],
    ]);
  });
  it("says what matters about one", () => {
    const ago = (t: number) => (t === 1 ? "now" : "5h");
    expect(about(m("a", { working: 2, waiting: 1, threads: 4 }), ago)).toBe("Desktop · 1 waiting for you");
    expect(about(m("a", { working: 2, waiting: 0, threads: 4 }), ago)).toBe("Desktop · 2 working");
    expect(about(m("a", { server: true, threads: 1 }), ago)).toBe("Server · 1 thread");
    expect(about(m("a", { via: "lan" }), ago)).toBe("Desktop · local network");
    expect(about(m("a", { via: "direct" }), ago)).toBe("Desktop · direct");
    expect(about(m("a", { online: false, lastSeen: 7 }), ago)).toBe("Desktop · seen 5h ago");
    expect(about(m("a", { online: false }), ago)).toBe("Desktop · seen just now");
    expect(about(m("a", { online: false, lastSeen: null }), ago)).toBe("Desktop");
    expect(size([1.94e9, 8e9])).toBe("1.9 of 8 GB");
  });
  it("comes from the machine that's asked", async () => {
    const [desktop, server] = await Promise.all([new MockClient().request({ t: "machines.get" }), new MockClient("s", true).request({ t: "machines.get" })]);
    if (desktop.t !== "machines" || server.t !== "machines") throw new Error("no list");
    expect(desktop.items.length).toBe(3);
    expect(server.items.map((x) => x.system)).toEqual([undefined]);
  });
});
