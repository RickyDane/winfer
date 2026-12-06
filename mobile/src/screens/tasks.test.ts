import { describe, expect, it } from "vitest";
import type { HomeTask, Pane } from "../protocol";
import { findTask, findTaskOrchestratorPane, noAgentsNote, resolveTaskThread, taskAgents, taskHow, taskOpen, taskOrchestratorPane, taskThreads, taskTitle } from "./tasks";

const pane = (id: string, more: Partial<Pane> = {}): Pane => ({ id, title: id, workspace: "repo", provider: null, status: "idle", message: null, updatedAt: 0, request: null, reply: null, ...more });
const task = (more: Partial<HomeTask>): HomeTask => ({ id: "t", number: 1, goal: "g", stage: "running", workspace: "repo", summary: "", mode: "light", panes: [], machine: null, remotePane: null, updatedAt: 0, ...more });

describe("taskAgents", () => {
  it("lists a task's own panes in its order, without those that are gone", () => {
    const panes = [pane("p1"), pane("p2")];
    expect(taskAgents(task({ panes: ["p2", "gone", "p1"] }), pane("home"), panes).map((p) => p.id)).toEqual(["p2", "p1"]);
  });

  it("finds a remote task's orchestrator on another paired machine only", () => {
    const home = pane("A~home", { machine: "A" });
    const panes = [pane("A~r", { machine: "A" }), pane("B~r", { machine: "B" }), pane("B~xr", { machine: "B" })];
    expect(taskAgents(task({ mode: "remote", remotePane: "r" }), home, panes).map((p) => p.id)).toEqual(["B~r"]);
    expect(taskAgents(task({ mode: "remote" }), home, panes)).toEqual([]);
    // Paired with the desktop alone: its own pane of that id isn't the remote one.
    expect(taskAgents(task({ mode: "remote", remotePane: "r" }), pane("home"), [pane("r")])).toEqual([]);
  });
});

describe("taskTitle and findTask", () => {
  it("prefers smart name and collapses multiline goals", () => {
    expect(taskTitle(task({ name: "  Auth refactor ", goal: "Long goal" }))).toBe("Auth refactor");
    expect(taskTitle(task({ goal: "Line one\n  line two" }))).toBe("Line one line two");
  });

  it("finds tasks by exact or bare id across multiple homes (primary first)", () => {
    const homeA = pane("A~home", { home: true, machine: "A", tasks: [task({ id: "A~t1", goal: "from A" })] });
    const homeB = pane("B~home", { home: true, machine: "B", tasks: [task({ id: "B~t1", goal: "from B" }), task({ id: "B~t2", goal: "only B" })] });
    expect(findTask([homeA, homeB], "B~t1")?.task.goal).toBe("from B");
    expect(findTask([homeA, homeB], "t1")?.task.goal).toBe("from A");
    expect(findTask([homeA, homeB], "t2")?.task.goal).toBe("only B");
    expect(findTask([homeA, homeB], "missing")).toBeNull();
  });
});

describe("taskThreads and resolveTaskThread", () => {
  it("opens a fork task's orchestrator by default and lists agents after it with status/needs-input", () => {
    const home = pane("home", { home: true });
    const p1 = pane("p1", { title: "claude · auth", status: "needs-input", request: { kind: "approval", text: "Allow test?" } });
    const p2 = pane("p2", { title: "codex · review", status: "working", message: "Checking diff" });
    const t = task({
      id: "t7",
      mode: "fork",
      panes: ["p1", "p2"],
      orchestrator: "home-task-t7",
      orchestratorState: { status: "working", message: "Coordinating", request: null, reply: null, background: [] },
    });

    const threads = taskThreads(t, home, [home, p1, p2]);
    expect(threads.map((x) => [x.id, x.label, x.kind, x.status, x.needsInput])).toEqual([
      ["home-task-t7", "Orchestrator", "orchestrator", "working", false],
      ["p1", "claude · auth", "agent", "needs-input", true],
      ["p2", "codex · review", "agent", "working", false],
    ]);

    expect(resolveTaskThread(t, home, [home, p1, p2])?.id).toBe("home-task-t7");
    expect(resolveTaskThread(t, home, [home, p1, p2], "p1")?.id).toBe("p1");
    // A picked pane that closed falls back to the orchestrator.
    expect(resolveTaskThread(t, home, [home, p1, p2], "gone")?.id).toBe("home-task-t7");
  });

  it("falls back cleanly for a fork task from an older desktop without orchestrator field", () => {
    const home = pane("home", { home: true });
    const p1 = pane("p1", { title: "agent 1" });
    const tWithAgent = task({ id: "t7", mode: "fork", panes: ["p1"] });
    expect(resolveTaskThread(tWithAgent, home, [home, p1])?.id).toBe("p1");

    const tNoAgents = task({ id: "t5", mode: "fork", panes: [] });
    expect(resolveTaskThread(tNoAgents, home, [home])).toBeNull();
  });

  it("resolves light tasks directly to their agent (and respects picked agent when multiple)", () => {
    const home = pane("home", { home: true });
    const p1 = pane("p1", { title: "first" });
    const p2 = pane("p2", { title: "second" });
    const t = task({ mode: "light", panes: ["p1", "p2"] });
    expect(resolveTaskThread(t, home, [home, p1, p2])?.id).toBe("p1");
    expect(resolveTaskThread(t, home, [home, p1, p2], "p2")?.id).toBe("p2");
    expect(resolveTaskThread(task({ mode: "light", panes: [] }), home, [home])).toBeNull();
  });

  it("resolves remote tasks to the remote orchestrator when reachable, else null", () => {
    const home = pane("A~home", { home: true, machine: "A" });
    const remote = pane("B~p-rem", { machine: "B", title: "Task 6", status: "error" });
    const t = task({ id: "A~t6", mode: "remote", machine: "Mock server 1", remotePane: "p-rem" });

    const hit = resolveTaskThread(t, home, [home, remote]);
    expect(hit).toMatchObject({ id: "B~p-rem", kind: "orchestrator", label: "Orchestrator on Mock server 1", status: "error" });
    expect(resolveTaskThread(t, home, [home])).toBeNull();
  });

  it("synthesizes and finds task orchestrator panes for direct deep-links", () => {
    const t = task({
      id: "A~t7",
      workspace: "winfer",
      workspaceId: "A~w1",
      mode: "fork",
      orchestrator: "A~home-task-t7",
      orchestratorState: { status: "needs-input", message: "Pick one", request: { kind: "question", text: "Pick?" }, reply: null },
    });
    const home = pane("A~home", { home: true, machine: "A", machineName: "mac", tasks: [t] });
    const built = taskOrchestratorPane(t, home);
    expect(built).toMatchObject({ id: "A~home-task-t7", home: true, machine: "A", machineName: "mac", workspaceId: "A~w1", status: "needs-input" });
    expect(findTaskOrchestratorPane([home], "A~home-task-t7")?.id).toBe("A~home-task-t7");
    expect(findTaskOrchestratorPane([home], "missing")).toBeNull();
  });
});

describe("task text", () => {
  it("counts merged and cancelled tasks as done", () => {
    expect(["failed", "ready", "merged", "cancelled"].map((stage) => taskOpen(task({ stage: stage as HomeTask["stage"] })))).toEqual([true, true, false, false]);
  });

  it("says how a task runs and why there's nothing to open", () => {
    expect(taskHow(task({}), 1)).toBe("one agent");
    expect(taskHow(task({ mode: "fork" }), 3)).toBe("orchestrated · 3 agents");
    expect(noAgentsNote(task({ mode: "remote", machine: "mini" }))).toContain("on mini hasn't shown up");
    expect(noAgentsNote(task({ mode: "remote", machine: "mini", remotePane: "r" }))).toContain("runs on mini");
    expect(noAgentsNote(task({ mode: "fork" }))).toContain("on your computer");
    expect(noAgentsNote(task({ stage: "merged" }))).toBe("Its agents have closed.");
  });
});
