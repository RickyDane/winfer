import { beforeEach, describe, expect, it, vi } from "vitest";

const store = new Map<string, string>();
beforeEach(() => {
  store.clear();
  (globalThis as { localStorage?: unknown }).localStorage = { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => void store.set(k, v) };
});
/** The module as a fresh launch of the app loads it. */
const launch = async () => {
  vi.resetModules();
  return import("./sections");
};

describe("sections", () => {
  it("start open, except Settled and Archived", async () => {
    const s = await launch();
    expect(["need", "work", "ready", "project:api", "settled", "archived"].map((k) => s.sectionOpen(k))).toEqual([true, true, true, true, false, false]);
  });
  it("stay as the user left them after a restart", async () => {
    const s = await launch();
    s.toggleSection("ready");
    s.toggleSection("settled");
    const again = await launch();
    expect(["ready", "settled", "work", "archived"].map((k) => again.sectionOpen(k))).toEqual([false, true, true, false]);
    again.toggleSection("ready");
    expect((await launch()).sectionOpen("ready")).toBe(true);
  });
  it("survive broken storage", async () => {
    store.set("winfer.sections", "[oops");
    expect((await launch()).sectionOpen("work")).toBe(true);
  });
});
