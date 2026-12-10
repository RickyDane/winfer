import { describe, expect, it } from "vitest";
import type { HomeTask, Pane } from "../protocol";
import { groupThreads, inProject, matchesItem, parseApproval, parseQuestion, threadItems } from "./threadList";

const pane = (id: string, status: Pane["status"], o: Partial<Pane> = {}): Pane => ({ id, title: id, workspace: "winfer", provider: "claude", status, message: null, updatedAt: 10, request: null, reply: null, ...o });
const task = (id: string, stage: HomeTask["stage"], panes: string[], o: Partial<HomeTask> = {}): HomeTask => ({
  id, number: 1, goal: `Goal ${id}`, stage, workspace: "api", summary: "", mode: "light", panes, machine: null, remotePane: null, updatedAt: 5, ...o,
});

describe("parseApproval / parseQuestion", () => {
  it("splits a tool call", () => {
    expect(parseApproval("Bash(npx wrangler deploy)\nDeploys the relay")).toEqual({ tool: "Bash", command: "npx wrangler deploy", note: "Deploys the relay" });
    expect(parseApproval("rm -rf dist")).toEqual({ tool: null, command: "rm -rf dist", note: null });
  });
  it("reads a form's step from its header", () => {
    expect(parseQuestion("Rollback (2/3)\nReversible or forward-only?")).toEqual({ name: "Rollback", step: 2, total: 3, body: "Reversible or forward-only?" });
    expect(parseQuestion("Ship it?")).toEqual({ name: null, step: null, total: null, body: "Ship it?" });
    expect(parseQuestion("Style\nWhich one do you like").name).toBe("Style");
  });
});

describe("threadItems", () => {
  it("sorts panes into sections by what they need", () => {
    const items = threadItems([
      pane("ask", "needs-input", { request: { kind: "question", text: "CI (1/3)\nRun it in CI?" } }),
      pane("run", "working", { message: "Editing a.rs" }),
      pane("fin", "done", { reply: "**All** done" }),
      pane("err", "error", { message: "exit 1" }),
      pane("old", "idle"),
      pane("arch", "done", { archived: true }),
    ]);
    const by = Object.fromEntries(items.map((i) => [i.title, i]));
    expect(by.ask).toMatchObject({ section: "need", line: "Asks: Run it in CI?", step: "1 of 3", ask: "question" });
    expect(by.run).toMatchObject({ section: "work", line: "Editing a.rs" });
    expect(by.fin).toMatchObject({ section: "ready", line: "All done" });
    expect(by.err).toMatchObject({ section: "ready", bad: true, line: "Stopped · exit 1" });
    expect(by.old.section).toBe("done");
    expect(by.arch.section).toBe("done");
  });
  it("folds a task's agents into one task row", () => {
    const home = pane("home", "idle", { home: true, title: "Home", tasks: [task("t1", "running", ["a1", "a2"], { name: "Fix login" })] });
    const items = threadItems([home, pane("a1", "working"), pane("a2", "done"), pane("solo", "done")]);
    expect(items.map((i) => i.title).sort()).toEqual(["Fix login", "Home", "solo"]);
    const t = items.find((i) => i.kind === "task")!;
    expect(t).toMatchObject({ section: "work", subs: 1, path: "/task/t1", ws: "api" });
  });
  it("puts a task whose agent asks under Needs you", () => {
    const home = pane("home", "idle", { home: true, tasks: [task("t", "running", ["a"])] });
    const t = threadItems([home, pane("a", "needs-input", { request: { kind: "approval", text: "Bash(ls)" } })]).find((i) => i.kind === "task")!;
    expect(t).toMatchObject({ section: "need", ask: "approval", code: "ls" });
  });
  it("keeps a task nothing works on yet out of Working", () => {
    const home = pane("home", "idle", { home: true, tasks: [task("t1", "running", ["a"]), task("t2", "running", ["b"]), task("t3", "planning", [])] });
    const items = threadItems([home, pane("a", "idle"), pane("b", "done", { reply: "ok" })]);
    const by = (id: string) => items.find((i) => i.key === `task:${id}`)!;
    expect(by("t1")).toMatchObject({ section: "done", line: "No activity yet" });
    expect(by("t2").section).toBe("ready");
    expect(by("t3")).toMatchObject({ section: "done", line: "No activity yet" });
  });
  it("counts a task with a background process as working", () => {
    const home = pane("home", "idle", { home: true, tasks: [task("t1", "running", ["a"])] });
    const bg = { id: "b", kind: "shell" as const, title: "tests", label: "shell", detail: null, startedAt: 1 };
    expect(threadItems([home, pane("a", "idle", { background: [bg] })]).find((i) => i.kind === "task")!.section).toBe("work");
  });
  it("puts settled threads in Settled unless they work or ask", () => {
    const home = pane("home", "idle", { home: true, tasks: [task("t1", "ready", ["a"], { settled: true }), task("t2", "running", ["w"], { settled: true })] });
    const items = threadItems([home, pane("a", "done"), pane("w", "working"), pane("s", "done", { settled: true }), pane("i", "idle", { settled: true }), pane("q", "needs-input", { settled: true, request: { kind: "approval", text: "Bash(ls)" } })]);
    const sec = (k: string) => items.find((i) => i.key === k)!.section;
    expect(sec("task:t1")).toBe("settled");
    expect(sec("task:t2")).toBe("work");
    expect(sec("pane:s")).toBe("settled");
    expect(sec("pane:i")).toBe("settled");
    expect(sec("pane:q")).toBe("need");
    const { groups } = groupThreads(items);
    expect(groups.map((g) => g.label)).toEqual(["Needs you", "Working", "Settled"]);
  });
  it("moves read Ready threads to Done until something new happens", () => {
    expect(threadItems([pane("r", "done", { updatedAt: 10 })], { "pane:r": 10 })[0].section).toBe("done");
    expect(threadItems([pane("r", "done", { updatedAt: 11 })], { "pane:r": 10 })[0].section).toBe("ready");
  });
});

describe("groupThreads", () => {
  const items = threadItems([
    pane("a", "working", { updatedAt: 1 }),
    pane("b", "working", { updatedAt: 3, workspace: "api" }),
    pane("c", "needs-input", { request: { kind: "approval", text: "x" } }),
    pane("d", "idle"),
  ], {}, new Set(["pane:a"]));
  it("groups by status, pinned first, Done apart", () => {
    const g = groupThreads(items);
    expect(g.groups.map((x) => x.key)).toEqual(["need", "work"]);
    expect(g.groups[1].items.map((i) => i.title)).toEqual(["a", "b"]);
    expect(g.done.map((i) => i.title)).toEqual(["d"]);
  });
  it("groups by project and filters to one", () => {
    expect(groupThreads(items, "project").groups.map((x) => x.label)).toEqual(["winfer", "api"]);
    expect(groupThreads(items, "status", "api").groups.flatMap((x) => x.items.map((i) => i.title))).toEqual(["b"]);
  });
  it("matches search words anywhere in the row", () => {
    expect(matchesItem(items[0], "win A")).toBe(true);
    expect(matchesItem(items[0], "nope")).toBe(false);
  });
});

describe("task rows", () => {
  it("speak for whichever of the task's agents asks", () => {
    const home = pane("home", "idle", { home: true, tasks: [task("t", "running", ["a", "b"])] });
    const t = threadItems([home, pane("a", "working"), pane("b", "needs-input", { request: { kind: "approval", text: "Bash(npx wrangler deploy)" } })]).find((i) => i.kind === "task")!;
    expect(t).toMatchObject({ section: "need", code: "npx wrangler deploy", pane: expect.objectContaining({ id: "b" }) });
  });
});

describe("inProject", () => {
  it("matches by workspace id, else by name and machine", () => {
    const [it0] = threadItems([pane("a", "idle", { workspaceId: "w1" })]);
    expect(inProject(it0, { id: "w1", name: "other" })).toBe(true);
    expect(inProject(it0, { id: "w2", name: "winfer" })).toBe(true);
    expect(inProject(it0, { id: "w2", name: "winfer", machine: "m2" })).toBe(false);
  });
});
