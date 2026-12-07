import { describe, expect, it } from "vitest";
import type { Item } from "./store";
import { buildDisplayRows, collapseTurns, describeStep, settleTurns, summarizeGroup, turnLabel } from "./workGroup";

const user = (key: string): Item => ({ kind: "user", key, text: "hi", at: 1 });
const text = (key: string, streaming = false): Item => ({ kind: "text", key, text: "hello", streaming });
const reason = (key: string, streaming = false, started = 1000, ended?: number): Extract<Item, { kind: "reasoning" }> => ({
  kind: "reasoning",
  key,
  text: "thinking",
  streaming,
  started,
  ended,
});
const tool = (key: string, ok?: boolean, started = 1000, ended?: number): Item => ({
  kind: "tool",
  key,
  name: "Bash",
  title: "ls",
  input: {},
  output: "",
  ok,
  started,
  ended,
});
const notice = (key: string): Item => ({ kind: "notice", key, text: "note", tone: "info" });

describe("buildDisplayRows", () => {
  it("shows a Working row right after a user message while busy", () => {
    const rows = buildDisplayRows([user("u1")], true, true);
    expect(rows).toEqual([
      { kind: "item", index: 0, key: "u1" },
      { kind: "working", key: "cw-working" },
    ]);
  });

  it("compacts reasoning, tools, and intermediate text into one active work group while running", () => {
    const items: Item[] = [user("u1"), reason("r1", false, 1000, 2000), tool("t1", true, 2000, 3000), text("a1"), tool("t2", undefined, 3000)];
    const rows = buildDisplayRows(items, true, true);
    expect(rows).toEqual([
      { kind: "item", index: 0, key: "u1" },
      { kind: "work", key: "wg-r1", start: 1, end: 4, active: true },
    ]);
  });

  it("settles the work group once final text arrives and turn completes", () => {
    const items: Item[] = [
      user("u1"),
      reason("r1", false, 1000, 2000),
      tool("t1", true, 2000, 4000),
      text("a1"),
      tool("t2", true, 4000, 8000),
      text("a2"),
    ];
    const rows = buildDisplayRows(items, false, true);
    expect(rows).toEqual([
      { kind: "item", index: 0, key: "u1" },
      { kind: "work", key: "wg-r1", start: 1, end: 4, active: false },
      { kind: "item", index: 5, key: "a2" },
    ]);
  });

  it("keeps notices outside the collapsed work group", () => {
    const items: Item[] = [
      user("u1"),
      tool("t1", true, 1000, 2000),
      tool("t2", true, 2000, 3000),
      notice("n1"),
      text("a2"),
    ];
    const rows = buildDisplayRows(items, false, true);
    expect(rows).toEqual([
      { kind: "item", index: 0, key: "u1" },
      { kind: "work", key: "wg-t1", start: 1, end: 2, active: false },
      { kind: "item", index: 3, key: "n1" },
      { kind: "item", index: 4, key: "a2" },
    ]);
  });

  it("keeps flat rows when compactTools is disabled", () => {
    const items: Item[] = [user("u1"), tool("t1", true, 1000, 2000), text("a1")];
    const rows = buildDisplayRows(items, false, false);
    expect(rows.map((r) => r.kind)).toEqual(["item", "item", "item"]);
  });
});

describe("summarizeGroup & describeStep", () => {
  it("counts tools and failures and keeps the last step", () => {
    const summary = summarizeGroup([tool("t1", true, 1000, 2500), tool("t2", false, 2500, 5000)], 0, 1);
    expect(summary.toolCount).toBe(2);
    expect(summary.failedCount).toBe(1);
    expect(summary.lastStep?.key).toBe("t2");
  });

  it("describes active steps as short subtle phrases", () => {
    expect(describeStep(null)).toBe("Working…");
    expect(describeStep(reason("r1", true))).toBe("Thinking…");
    expect(describeStep(reason("r1", false, 1000, 2000))).toBe("Working…");
    expect(
      describeStep({ kind: "tool", key: "t1", name: "Read", title: "src/features/code/Transcript.tsx", input: {}, output: "", started: 1 }),
    ).toBe("Reading Transcript.tsx");
    expect(
      describeStep({ kind: "tool", key: "t2", name: "Edit", title: "native/crates/winfer-app/src/ui/code_view.rs", input: {}, output: "", started: 1 }),
    ).toBe("Editing code_view.rs");
    expect(
      describeStep({ kind: "tool", key: "t3", name: "Bash", title: "cargo test", input: { description: "Run unit tests" }, output: "", started: 1 }),
    ).toBe("Run unit tests");
    expect(
      describeStep({ kind: "tool", key: "t4", name: "Bash", title: "cargo test -p winfer-app", input: {}, output: "", started: 1 }),
    ).toBe("Running cargo test -p winfer-app");
    expect(
      describeStep({ kind: "tool", key: "t5", name: "WebFetch", title: "https://docs.rs/gpui/latest", input: {}, output: "", started: 1 }),
    ).toBe("Fetching docs.rs");
    expect(
      describeStep({ kind: "tool", key: "t6", name: "Bash", title: "ls", input: { description: "list project files" }, output: "", started: 1 }),
    ).toBe("List project files");
    expect(
      describeStep({ kind: "tool", key: "t7", name: "winfer · bg", title: "start web-os static server", input: {}, output: "", started: 1 }),
    ).toBe("Start web-os static server");
  });
});

describe("collapseTurns", () => {
  const error = (key: string): Item => ({ kind: "notice", key, text: "boom", tone: "error" });
  const rows = (items: Item[], busy = false, open: string[] = [], ends: Record<string, number> = { u1: 134_001 }) =>
    collapseTurns(items, buildDisplayRows(items, busy, true), busy, ends, new Set(open));
  const keys = (r: ReturnType<typeof rows>) => r.map((x) => x.key);

  it("folds a finished turn into one row, expandable to the whole middle", () => {
    const items = [user("u1"), tool("t1", true), text("a1"), tool("t2", true), text("a2")];
    expect(keys(rows(items))).toEqual(["u1", "turn-u1", "a2"]);
    expect(rows(items)[1]).toMatchObject({ ms: 134_000, steps: 2 });
    expect(turnLabel(134_000, 2)).toBe("Worked for 2m 14s · 2 steps");
    expect(turnLabel(null, 1)).toBe("Worked · 1 step");
    expect(keys(rows(items, false, ["turn-u1"]))).toEqual(["u1", "turn-u1", "wg-t1", "a2"]);
  });

  it("keeps a running turn, steered messages included, as it is", () => {
    const items = [user("u1"), tool("t1", true), text("a1"), user("u2"), tool("t2")];
    expect(rows(items, true, [], {})).toEqual(buildDisplayRows(items, true, true));
  });

  it("handles no middle, no answer, errors and work after the answer", () => {
    expect(keys(rows([user("u1"), text("a1")]))).toEqual(["u1", "a1"]);
    expect(keys(rows([user("u1"), tool("t1", true)]))).toEqual(["u1", "turn-u1"]);
    expect(keys(rows([user("u1"), tool("t1", true), error("e1"), text("a1"), notice("n1")]))).toEqual(["u1", "turn-u1", "e1", "a1", "n1"]);
    expect(keys(rows([user("u1"), tool("t1", true), text("a1"), tool("t2", true)]))).toEqual(["u1", "turn-u1", "a1"]);
  });

  it("records turn ends per user message", () => {
    const at = (key: string, time: number): Item => ({ kind: "user", key, text: "hi", at: time });
    expect(settleTurns([at("u1", 10), at("u2", 20)], {}, 50)).toEqual({ u1: 20, u2: 50 });
    expect(settleTurns([at("u1", 10), at("u2", 20)], { u1: 15 }, 50)).toEqual({ u1: 15, u2: 50 });
  });
});
