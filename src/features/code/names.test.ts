import { describe, expect, it } from "vitest";
import { baseSpec, fastSpec, isFast, modelTier } from "./names";

describe("modelTier", () => {
  it("reads the tier from the model's name", () => {
    expect(modelTier("claude/haiku")).toBe("fast");
    expect(modelTier("claude/sonnet")).toBe("balanced");
    expect(modelTier("claude/opus")).toBe("frontier");
    expect(modelTier("claude/fable")).toBe("frontier");
    expect(modelTier("codex/gpt-6-mini")).toBe("fast");
    expect(modelTier("opencode/google/gemini-3-flash")).toBe("fast");
    expect(modelTier("codex/gpt-6.1-pro-fast")).toBe("frontier");
    expect(modelTier("local/claude-opus-4-6-fast", "Anthropic · up to 2.5x speed, higher usage")).toBe("frontier");
    expect(modelTier("local/claude-mythos-5-2-fast", "Anthropic · up to 2.5x speed, higher usage")).toBe("frontier");
  });

  it("falls back on the backend's description, the name winning", () => {
    expect(modelTier("codex/gpt-6.1-sol", "Codex · Frontier agentic coding model")).toBe("frontier");
    expect(modelTier("codex/gpt-6-luna", "Codex · Fast, cheap model")).toBe("fast");
    expect(modelTier("claude/haiku", "most capable")).toBe("fast");
    expect(modelTier("chatgpt/gpt-6.1-sol", "ChatGPT account · winfer tools")).toBe("balanced");
  });
});

describe("fast twins", () => {
  it("detects and resolves Anthropic Custom API -fast twins", () => {
    const models = [{ spec: "local/claude-opus-4-6" }, { spec: "local/claude-opus-4-6-fast" }, { spec: "local/claude-sonnet-4-5" }];
    expect(isFast("local/claude-opus-4-6-fast")).toBe(true);
    expect(isFast("local/claude-opus-4-6")).toBe(false);
    expect(baseSpec("local/claude-opus-4-6-fast")).toBe("local/claude-opus-4-6");
    expect(fastSpec("local/claude-opus-4-6", models)).toBe("local/claude-opus-4-6-fast");
    expect(fastSpec("local/claude-opus-4-6-fast", models)).toBe("local/claude-opus-4-6-fast");
    expect(fastSpec("local/claude-sonnet-4-5", models)).toBeNull();
  });
});
