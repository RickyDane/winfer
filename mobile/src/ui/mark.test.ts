import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import type { Pane } from "../protocol";
import { paneMark, threadMark } from "./mark";
import { threadItems } from "./threadList";

const vectors = JSON.parse(readFileSync(new URL("../../../docs/mobile/test-vectors.json", import.meta.url), "utf8")) as {
  marks: { provider: string; model?: string; mark: string }[];
};

describe("thread marks", () => {
  it("match the desktop's", () => {
    expect(vectors.marks.length).toBeGreaterThan(10);
    for (const v of vectors.marks) expect(threadMark(v.provider, v.model), `${v.provider} on ${v.model}`).toBe(v.mark);
  });

  it("follow a pane's model as it switches", () => {
    const pane: Pane = { id: "p", title: "t", workspace: "w", provider: "winfer", status: "idle", message: null, updatedAt: 1, request: null, reply: null };
    const shown = (model?: string) => threadItems([{ ...pane, model }])[0].mark;
    expect([shown(), shown("claude/claude-haiku-5-5"), shown("codex/gpt-6.1-sol"), shown("agy/gemini-4-pro")]).toEqual(["winfer", "claude", "openai", "agy"]);
  });

  it("fall back to a chat's config on an older desktop, and leave shells alone", () => {
    expect(paneMark({ provider: "winfer", config: { model: "claude/opus", label: "Opus", effort: "high", efforts: [] } })).toBe("claude");
    expect(paneMark({ provider: null })).toBeNull();
  });
});
