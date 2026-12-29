import { describe, expect, it } from "vitest";
import type { CloudOffers, CloudProvider, CloudServer, CloudSize } from "../protocol";
import { clock, few, isGitUrl, joinPath, linkedGroups, mergedProvider, mergedServers, money, monthly, moving, sizeAt, sizesAt, summary } from "./cloud";

const size = (id: string, memory: number, prices: Record<string, number>): CloudSize => ({ id, cores: 2, memory, disk: 40, arm: false, prices: Object.fromEntries(Object.entries(prices).map(([k, v]) => [k, [v, v / 730]])) });
const offers = { sizes: [size("s", 2, { a: 3, b: 3 }), size("m", 4, { a: 5 }), size("l", 8, { a: 9, b: 9 }), size("xl", 16, { a: 20, b: 18 }), size("xxl", 32, { a: 40 })] } as CloudOffers;

describe("what's picked in an order", () => {
  it("starts with a few roomy sizes and keeps the chosen one", () => {
    const there = sizesAt(offers, "a");
    expect(few(there, "m").map((s) => s.id)).toEqual(["m", "l", "xl"]);
    expect(few(there, "s").map((s) => s.id)).toEqual(["m", "l", "xl", "s"]);
    expect(few([offers.sizes[0]], "s").map((s) => s.id)).toEqual(["s"]);
  });
  it("falls back to the cheapest roomy size where the chosen one can't be had", () => {
    expect(sizeAt(offers, "b", "l")).toBe("l");
    expect(sizeAt(offers, "b", "m")).toBe("l");
    expect(sizeAt(offers, "nowhere", "m")).toBe("m");
  });
});

describe("words", () => {
  it("writes money, prices and clocks", () => {
    expect(money("EUR", 6.5)).toBe("€6.50");
    expect(money("CHF", 6.5)).toBe("6.50 CHF");
    expect([monthly("$40.00", false), monthly("$0.00", true), monthly("", false)]).toEqual(["$40/month", "Free", ""]);
    expect(clock(67_900)).toBe("1:07");
  });
  it("sums a provider up", () => {
    const p = { connected: true, asked: true, servers: [], name: "Vultr" } as unknown as CloudProvider;
    const s = (is: CloudServer["is"], words: string) => ({ name: "agents", is, words }) as CloudServer;
    expect(summary({ ...p, connected: false })).toBe("Not connected");
    expect(summary(p)).toBe("No servers");
    expect(summary({ ...p, servers: [s("ready", "Ready")] })).toBe("1 server");
    expect(summary({ ...p, servers: [s("making", "Being set up")] })).toBe("agents: being set up");
    expect(summary({ ...p, error: "No." })).toBe("Couldn't be asked");
    expect([moving(p), moving({ ...p, servers: [s("deleting", "Deleting…")] })]).toEqual([false, true]);
  });
  it("tells a repository from a folder", () => {
    expect([isGitUrl("https://github.com/a/b"), isGitUrl("git@github.com:a/b.git"), isGitUrl("~/code"), isGitUrl("https://a b")]).toEqual([true, true, false, false]);
    expect([joinPath("~", "a"), joinPath("/", "a")]).toEqual(["~/a", "/a"]);
  });
});

describe("linked computers", () => {
  const data = (id: string, linked: string[], on = true) => ({ on, id, linked, providers: [] });
  const server = (server: string | null, linked: string | null) => ({ server, linked, name: server ?? "failed" }) as CloudServer;
  const at = (up: boolean, connected: boolean, servers: CloudServer[]) => ({ host: { up }, p: { id: "vultr", connected, asked: connected, connecting: false, error: null, servers } as unknown as CloudProvider });

  it("are one group, the others aren't", () => {
    const said = { a: data("A", ["B"]), b: data("B", []), c: data("C", []), d: data("D", ["B"]), old: { on: true, providers: [] } };
    expect(linkedGroups(["a", "b", "c", "d", "old", "silent"], (h) => said[h as keyof typeof said])).toEqual([["a", "b", "d"], ["c"], ["old"], ["silent"]]);
    expect(linkedGroups(["a", "b"], (h) => (h === "a" ? data("A", ["B"], false) : data("B", ["A"])))).toEqual([["a"], ["b"]]);
  });

  it("list each server once, from the one that made it", () => {
    const [paired, made] = [at(true, true, [server("1", "paired")]), at(true, true, [server("1", null), server(null, null)])];
    expect(mergedServers([paired, made]).map((x) => [x.host, x.s.server])).toEqual([[made.host, "1"], [made.host, null]]);
    const away = at(false, true, [server("1", null)]);
    expect(mergedServers([away, paired])[0].host).toBe(paired.host);
  });

  it("are connected if one of them is", () => {
    const p = mergedProvider([at(true, false, []), at(true, true, [server("1", null)])]);
    expect([p.connected, p.asked, p.servers.length]).toEqual([true, true, 1]);
  });
});
