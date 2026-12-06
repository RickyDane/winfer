import { qualify } from "../multi";
import type { AgentStatus, HomeTask, Pane, TaskStage } from "../protocol";

export const STAGE_LABEL: Record<TaskStage, string> = {
  planning: "Planning",
  running: "Running",
  checking: "Checking",
  "needs-you": "Needs you",
  ready: "Ready",
  merged: "Merged",
  failed: "Failed",
  cancelled: "Cancelled",
};

/** Still being worked on or waiting for the user. */
export const taskOpen = (t: HomeTask) => t.stage !== "merged" && t.stage !== "cancelled";

/** Single-line title for a task header: smart name when set, else its collapsed goal. */
export function taskTitle(task: HomeTask): string {
  const name = task.name?.trim();
  if (name) return name;
  return task.goal.replace(/\s+/g, " ").trim();
}

/** Find a task and its Home pane by qualified id (or bare id, primary machine first). */
export function findTask(panes: Pane[], taskId: string): { home: Pane; task: HomeTask } | null {
  const homes = panes.filter((p) => p.home && p.tasks?.length);
  for (const home of homes) {
    const exact = home.tasks!.find((t) => t.id === taskId);
    if (exact) return { home, task: exact };
  }
  if (!taskId.includes("~")) {
    const suffix = `~${taskId}`;
    for (const home of homes) {
      const bare = home.tasks!.find((t) => t.id.endsWith(suffix));
      if (bare) return { home, task: bare };
    }
  }
  return null;
}

/** Build a synthetic Pane for a forked task's orchestrator so Thread can display and interact with it. */
export function taskOrchestratorPane(task: HomeTask, home: Pane): Pane | null {
  if (task.mode !== "fork" || !task.orchestrator) return null;
  const st = task.orchestratorState;
  return {
    id: task.orchestrator,
    title: "Orchestrator",
    workspace: task.workspace,
    workspaceId: task.workspaceId ?? "",
    machine: home.machine,
    machineName: home.machineName,
    provider: "winfer",
    status: st?.status ?? "idle",
    message: st?.message ?? null,
    updatedAt: st?.updatedAt ?? task.updatedAt,
    request: st?.request ?? null,
    reply: st?.reply ?? null,
    config: st?.config ?? null,
    background: st?.background ?? [],
    home: true,
  };
}

/** Look up a forked task orchestrator pane by its pane id (supports direct `/pane/<orchId>` deep-links). */
export function findTaskOrchestratorPane(panes: Pane[], paneId: string): Pane | null {
  for (const home of panes) {
    if (!home.home || !home.tasks?.length) continue;
    for (const t of home.tasks) {
      if (t.orchestrator === paneId) return taskOrchestratorPane(t, home);
    }
  }
  return null;
}

/** The agents of a task of `home`'s that this phone can open. A remote task's is on whichever other paired machine lists it. */
export function taskAgents(task: HomeTask, home: Pane, panes: Pane[]): Pane[] {
  if (task.mode !== "remote") return task.panes.flatMap((id) => panes.find((p) => p.id === id) ?? []);
  const bare = task.remotePane;
  if (!bare) return [];
  return panes.filter((p) => p.machine && p.machine !== home.machine && p.id === qualify(p.machine, bare));
}

export interface TaskThread {
  id: string;
  label: string;
  kind: "orchestrator" | "agent";
  pane: Pane;
  status: AgentStatus;
  needsInput: boolean;
  detail: string | null;
}

/** Every openable thread of a task in desktop order: a fork's orchestrator first, then its agents. */
export function taskThreads(task: HomeTask, home: Pane, panes: Pane[]): TaskThread[] {
  const threads: TaskThread[] = [];
  if (task.mode === "fork") {
    const orch = taskOrchestratorPane(task, home);
    if (orch) {
      threads.push({
        id: orch.id,
        label: "Orchestrator",
        kind: "orchestrator",
        pane: orch,
        status: orch.status,
        needsInput: orch.status === "needs-input" || !!orch.request,
        detail: orch.request?.text.split("\n")[0] ?? orch.message,
      });
    }
  }
  const agents = taskAgents(task, home, panes);
  for (const p of agents) {
    const remoteOrch = task.mode === "remote";
    threads.push({
      id: p.id,
      label: remoteOrch ? (task.machine ? `Orchestrator on ${task.machine}` : "Orchestrator") : p.title,
      kind: remoteOrch ? "orchestrator" : "agent",
      pane: p,
      status: p.status,
      needsInput: p.status === "needs-input" || !!p.request,
      detail: p.request?.text.split("\n")[0] ?? p.message,
    });
  }
  return threads;
}

/**
 * Mirrors desktop `home_nav::who()`: picked thread if still present, else a fork's orchestrator
 * (falling back to its first agent on older desktops that don't send `orchestrator`), else a
 * light/remote task's first openable pane.
 */
export function resolveTaskThread(task: HomeTask, home: Pane, panes: Pane[], pickedPaneId?: string): TaskThread | null {
  const threads = taskThreads(task, home, panes);
  if (!threads.length) return null;
  if (pickedPaneId) {
    const exact = threads.find((th) => th.id === pickedPaneId);
    if (exact) return exact;
    if (!pickedPaneId.includes("~")) {
      const suffix = `~${pickedPaneId}`;
      const bare = threads.find((th) => th.id.endsWith(suffix));
      if (bare) return bare;
    }
  }
  if (task.mode === "fork") {
    return threads.find((th) => th.kind === "orchestrator") ?? threads[0];
  }
  return threads[0];
}

export function taskHow(task: HomeTask, agents: number): string {
  if (task.mode === "remote") return "on another machine";
  if (task.mode === "fork") return agents > 1 ? `orchestrated · ${agents} agents` : "orchestrated";
  return agents > 1 ? `${agents} agents` : "one agent";
}

/** Why a task has nothing to open. */
export function noAgentsNote(task: HomeTask): string {
  if (task.mode === "remote") {
    const machine = task.machine ?? "another machine";
    if (!task.remotePane) return `Its orchestrator on ${machine} hasn't shown up yet.`;
    return `Its orchestrator runs on ${machine}. It opens here while that machine is paired with this phone, connected, and still running it.`;
  }
  if (!taskOpen(task)) return "Its agents have closed.";
  if (task.mode === "fork") return "No agents on it yet. Its orchestrator's chat is in winfer on your computer.";
  return "No agent is on it right now.";
}
