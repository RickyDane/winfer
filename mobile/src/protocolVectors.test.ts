import { describe, expect, it } from "vitest";
import vectors from "../../docs/mobile/test-vectors.json";
import { initialState } from "./client";
import { has } from "./features";
import type { Changes, Form, PlanItem, PullRequest, TurnStats, UsageAccount } from "./protocol";
import { DESKTOP_MODES, modeName, modeOf, modeIcon } from "./ui/modes";
import { fileDelta, formAnswer, planTitle, prLook, statsLine } from "./ui/extras";

// docs/mobile/test-vectors.json "protocol": the desktop's tests (winfer-core code::mobile) build the same shapes.
const v = vectors.protocol;

describe("protocol extension vectors", () => {
  it("reads features from the welcome; an older desktop has none", () => {
    const s = { ...initialState(), welcome: { ...v.welcome, features: v.welcome.features } };
    expect(v.welcome.features).toEqual(v.features);
    for (const f of v.features) expect(has(s, f as never)).toBe(true);
    const old = { ...initialState(), welcome: v.welcomeOld };
    expect(has(old, "pr")).toBe(false);
    expect(has(old, "push.prefs")).toBe(false);
  });

  it("asks each machine for its own features", () => {
    const s = { ...initialState(), machines: [{ id: "a", name: "A", primary: true, socket: "open" as const, desktopOnline: true, welcome: v.welcome, providers: [], defaultProvider: null, error: null }, { id: "b", name: "B", primary: false, socket: "open" as const, desktopOnline: true, welcome: v.welcomeOld, providers: [], defaultProvider: null, error: null }] };
    expect(has(s, "form", { machine: "a" })).toBe(true);
    expect(has(s, "form", { machine: "b" })).toBe(false);
  });

  it("formats stats, plan and PR chips", () => {
    expect(statsLine(v.stats as TurnStats)).toBe(v.statsLine);
    expect(planTitle(v.plan as PlanItem[])).toBe("Plan · 1 of 3 done");
    expect(prLook(v.pr as PullRequest)).toEqual({ icon: "pr", tone: "warnc", word: "Checks running" });
    expect(prLook({ ...(v.pr as PullRequest), state: "draft", checks: null }).word).toBe("Draft");
  });

  it("sends a form's answers at once, skipped ones empty", () => {
    expect(formAnswer("p1", v.form as Form, ["Transaction", undefined])).toEqual(v.answer);
  });

  it("reads changes and usage accounts", () => {
    const c = v.changes as unknown as Changes;
    expect(c.files.map(fileDelta)).toEqual(["+48 −3", "+112", "−40", "binary"]);
    expect(c.files.reduce((n, f) => n + f.add, 0)).toBe(c.add);
    const accounts = v.usage.providers[0].accounts as UsageAccount[];
    expect(accounts.findIndex((a) => a.active)).toBe(1);
    expect(v.usage.autoSwitch).toBe(true);
  });

  it("names the modes Autopilot but keeps the wire ids", () => {
    // What the desktop sends, and what the phone offers for a new thread, are the same list.
    expect(DESKTOP_MODES).toEqual(v.modes);
    expect(v.modes.map((m) => m.id)).toEqual(["ask", "auto-edit", "plan", "yolo-plan", "yolo"]);
    // Older desktops still say "Yolo": shown as Autopilot.
    for (const [old, now] of Object.entries(v.legacyModeLabels)) expect(modeName(old)).toBe(now);
    expect(modeName("Auto-edit")).toBe("Auto-edit");
    expect(modeName(undefined)).toBe("");
    // The sheet's icon and chip follow the old id and the `yolo` flag.
    expect(modeIcon("yolo")).toBe("m-yolo");
    expect(modeOf("Yolo", true).label).toBe("Autopilot");
    expect(modeOf("Autopilot plan", false).label).toBe("Autopilot");
    // No user-facing mode text says Yolo.
    for (const m of [...DESKTOP_MODES, ...v.modes]) expect(`${m.label} ${m.hint}`).not.toMatch(/yolo/i);
  });
});
