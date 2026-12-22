import { describe, expect, it } from "vitest";
import type { Message } from "../protocol";
import { buildDisplayRows, collapseTurns, describeStep, turnLabel, workGroupSummary } from "./compactTools";

const user = (id: string): Message => ({ id, role: "user", text: "hi", ts: 1000 });
const assistant = (id: string): Message => ({ id, role: "assistant", text: "ok", ts: null });
const tool = (id: string, toolName = "Bash", text = "ls", extra: Partial<Message> = {}): Message => ({
  id,
  role: "tool",
  tool: toolName,
  text,
  ts: 1000,
  ended: 2000,
  state: "done",
  ...extra,
});

const report = { title: "T", subtitle: null, blocks: [] };

describe("visualize reports", () => {
  it("stay rows of their own between tool runs, in both modes", () => {
    const msgs = [user("u1"), tool("t1"), tool("t2"), tool("v", "visualize", "T", { report }), tool("t3"), tool("t4")];
    for (const compact of [true, false]) {
      const kinds = buildDisplayRows(msgs, false, false, compact).rows.map((r) => (r.kind === "msg" ? r.msg.id : r.kind));
      expect(kinds).toEqual(compact ? ["u1", "work-group", "v", "work-group"] : ["u1", "tools", "v", "tools"]);
    }
  });

  it("fall back to a tool row when the call failed", () => {
    const msgs = [user("u1"), tool("v", "visualize", "T", { report, state: "failed" })];
    expect(buildDisplayRows(msgs, false, false, false).rows.map((r) => r.kind)).toEqual(["msg", "tools"]);
  });
});

describe("buildDisplayRows (compact tools)", () => {
  it("groups multi-tool runs into work groups and leaves single finished tools direct", () => {
    const msgs = [
      user("u1"),
      tool("t1", "Read", "src/a.ts", { ts: 1000, ended: 2000 }),
      tool("t2", "Edit", "src/a.ts", { ts: 2000, ended: 4000 }),
      assistant("a1"),
      tool("t3", "Bash", "pnpm test", { ts: 4000, ended: 8000 }),
      assistant("a2"),
    ];
    const { rows, hasLiveGroup } = buildDisplayRows(msgs, false, false, true);
    expect(hasLiveGroup).toBe(false);
    expect(rows.map((r) => r.kind)).toEqual(["msg", "work-group", "msg", "tools", "msg"]);
    if (rows[1].kind === "work-group") {
      expect(rows[1].key).toBe("wg-t1");
      expect(rows[1].active).toBe(false);
      expect(rows[1].msgs.map((m) => m.id)).toEqual(["t1", "t2"]);
      expect(workGroupSummary(rows[1].msgs)).toBe("2 tool calls");
    }
    if (rows[3].kind === "tools") {
      expect(rows[3].msgs.map((m) => m.id)).toEqual(["t3"]);
    }
  });

  it("keeps a trailing live single tool as an active work group and flags hasLiveGroup", () => {
    const msgs = [
      user("u1"),
      tool("t1", "Read", "src/a.ts"),
      tool("t2", "Grep", "foo"),
      assistant("a1"),
      tool("t3", "Bash", "pnpm test", { state: "running", ended: null }),
    ];
    const { rows, hasLiveGroup } = buildDisplayRows(msgs, true, false, true);
    expect(hasLiveGroup).toBe(true);
    expect(rows.map((r) => r.kind)).toEqual(["msg", "work-group", "msg", "work-group"]);
    if (rows[3].kind === "work-group") {
      expect(rows[3].active).toBe(true);
      expect(rows[3].thinking).toBe(false);
    }
  });

  it("does not report hasLiveGroup when assistant text follows the tools while busy", () => {
    const msgs = [user("u1"), tool("t1"), tool("t2"), assistant("a1")];
    const { hasLiveGroup } = buildDisplayRows(msgs, true, false, true);
    expect(hasLiveGroup).toBe(false);
  });

  it("preserves flat tool runs when compactTools is disabled", () => {
    const msgs = [user("u1"), tool("t1"), tool("t2"), assistant("a1")];
    const { rows, hasLiveGroup } = buildDisplayRows(msgs, false, false, false);
    expect(hasLiveGroup).toBe(false);
    expect(rows.map((r) => r.kind)).toEqual(["msg", "tools", "msg"]);
  });
});

describe("describeStep", () => {
  it("matches native-gpui step descriptions", () => {
    expect(describeStep(null)).toBe("Working…");
    expect(describeStep(tool("t1", "Read", "src/ui/code_view.rs"), true)).toBe("Thinking…");
    expect(describeStep(tool("t1", "Read", "src/ui/code_view.rs"))).toBe("Reading code_view.rs");
    expect(describeStep(tool("t2", "Bash", "cargo test", { desc: "list project files" }))).toBe("List project files");
    expect(describeStep(tool("t3", "WebFetch", "https://docs.rs/gpui"))).toBe("Fetching docs.rs");
    expect(describeStep(tool("t4", "Write", ""))).toBe("Writing file");
    expect(describeStep(tool("t6", "Edit", "src/server.js, src/os.css"))).toBe("Editing server.js +1");
    expect(describeStep(tool("t5", "winfer · bg", "start web-os static server"))).toBe("Start web-os static server");
  });
});

describe("collapseTurns", () => {
  const rows = (msgs: Message[], busy = false, open: string[] = []) =>
    collapseTurns(buildDisplayRows(msgs, busy, false, true).rows, busy, new Set(open));
  const ids = (r: ReturnType<typeof rows>) => r.map((x) => (x.kind === "msg" ? x.msg.id : x.key));
  const done = (id: string): Message => ({ ...user(id), ended: 135_000 });

  it("folds a finished turn into one row, expandable to the whole middle", () => {
    const msgs = [done("u1"), tool("t1"), tool("t2"), assistant("a1"), tool("t3"), assistant("a2")];
    expect(ids(rows(msgs))).toEqual(["u1", "turn-u1", "a2"]);
    expect(rows(msgs)[1]).toMatchObject({ ms: 134_000, steps: 3 });
    expect(turnLabel(134_000, 3)).toBe("Worked for 2m 14s · 3 steps");
    expect(turnLabel(null, 1)).toBe("Worked · 1 step");
    expect(ids(rows(msgs, false, ["turn-u1"]))).toEqual(["u1", "turn-u1", "wg-t1", "a1", "t-t3", "a2"]);
  });

  it("keeps visualize reports out of the fold, in place", () => {
    const msgs = [done("u1"), tool("t1"), tool("v", "visualize", "T", { report }), tool("t2"), assistant("a1")];
    const out = rows(msgs);
    expect(ids(out)).toEqual(["u1", "turn-u1", "v", "a1"]);
    expect(out[1]).toMatchObject({ steps: 2 });
    expect(ids(rows([done("u1"), tool("v", "visualize", "T", { report })]))).toEqual(["u1", "v"]);
  });

  it("folds app-event notices before the answer, as in Home", () => {
    const ev: Message = { ...assistant("ev1"), role: "notice", kind: "event", event: "finished" } as Message;
    const msgs = [done("u1"), tool("t1"), ev, assistant("a1")];
    expect(ids(rows(msgs))).toEqual(["u1", "turn-u1", "a1"]);
  });

  it("keeps the running turn as it is while older ones fold", () => {
    const msgs = [done("u0"), tool("t0"), assistant("a0"), { ...user("u1"), live: true }, tool("t1"), user("u2"), tool("t2")];
    expect(ids(rows(msgs, true))).toEqual(["u0", "turn-u0", "a0", "u1", "t-t1", "u2", "wg-t2"]);
  });

  it("shows no row without a middle, and only the row without an answer", () => {
    expect(ids(rows([user("u1"), assistant("a1")]))).toEqual(["u1", "a1"]);
    const only = rows([user("u1"), tool("t1")]);
    expect(ids(only)).toEqual(["u1", "turn-u1"]);
    // No recorded end (a session file): the last timestamp.
    expect(only[1]).toMatchObject({ ms: 1000 });
  });
});
