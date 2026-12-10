import { beforeAll, describe, expect, it } from "vitest";
import { pref, setPref } from "./prefs";

beforeAll(() => {
  const m = new Map<string, string>();
  (globalThis as { localStorage?: unknown }).localStorage = { getItem: (k: string) => m.get(k) ?? null, setItem: (k: string, v: string) => void m.set(k, v) };
});

describe("prefs", () => {
  it("are on until turned off", () => {
    expect(pref("haptics")).toBe(true);
    setPref("haptics", false);
    expect(pref("haptics")).toBe(false);
    expect(pref("banner")).toBe(true);
  });
});
