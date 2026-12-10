import type { HomeTask, Pane, PaneRequest, PullRequest } from "../protocol";
import { paneMark } from "./mark";
import { STAGE_LABEL, taskAgents, taskOrchestratorPane, taskTitle } from "../screens/tasks";

/** The Threads list's sections, as the mockup names them. */
export type Section = "need" | "work" | "ready" | "settled" | "done";
export const SECTION_LABEL: Record<Section, string> = { need: "Needs you", work: "Working", ready: "Ready", settled: "Settled", done: "Done" };
export type GroupBy = "status" | "project" | "machine";

/** One row of the Threads list: an agent pane, or one of Home's tasks (its agents become its sub-threads). */
export interface ThreadItem {
  key: string;
  kind: "pane" | "task";
  /** The pane the row's actions go to (a task's orchestrator or first agent). */
  pane: Pane | null;
  task?: HomeTask;
  ws: string;
  machine?: string;
  title: string;
  provider: string | null;
  /** The logo it shows (`threadMark`). */
  mark: string | null;
  updatedAt: number;
  section: Section;
  /** What the thread is doing, one line. */
  line: string;
  /** `code` shown in the line (an approval's command). */
  code?: string;
  /** "2 of 3": a multi-question form's step. */
  step?: string;
  ask?: PaneRequest["kind"];
  bad?: boolean;
  pinned?: boolean;
  /** Where tapping it goes. */
  path: string;
  /** Sub-threads (a task's agents). */
  subs: number;
  /** The pull request of its branch (feature `pr`): a task's first agent's that has one. */
  pr?: PullRequest | null;
}

/** "Bash(pnpm test src/auth)\nRun the tests" → tool "Bash", command "pnpm test src/auth", note "Run the tests". */
export function parseApproval(text: string): { tool: string | null; command: string; note: string | null } {
  const [first, ...rest] = text.split("\n");
  const m = first.match(/^([A-Za-z][\w.-]*)\((.*)\)\s*$/);
  const note = rest.join("\n").trim() || null;
  if (m) return { tool: m[1], command: m[2], note };
  return { tool: null, command: first, note };
}

/** A question's header line ("Rollback (2/3)") apart from the question: name, step and total. */
export function parseQuestion(text: string): { name: string | null; step: number | null; total: number | null; body: string } {
  const lines = text.split("\n");
  const head = lines.length > 1 && lines[0].length < 60 && !/\?\s*$/.test(lines[0]) ? lines[0] : null;
  const body = (head ? lines.slice(1).join("\n") : text).trim();
  if (!head) return { name: null, step: null, total: null, body };
  const m = head.match(/^(.*?)\s*\((\d+)\s*\/\s*(\d+)\)\s*$/);
  if (m) return { name: m[1].trim() || null, step: Number(m[2]), total: Number(m[3]), body };
  return { name: head.trim(), step: null, total: null, body };
}

const clean = (s: string | null | undefined) => (s ? s.replace(/[#*`_>]/g, "").replace(/\s+/g, " ").trim() : "");

function paneLine(p: Pane): Pick<ThreadItem, "line" | "code" | "step" | "ask" | "bad"> {
  if (p.request?.kind === "approval") {
    const a = parseApproval(p.request.text);
    return { line: "Wants to run", code: a.command, ask: "approval" };
  }
  if (p.request) {
    const q = parseQuestion(p.request.text);
    return { line: `Asks: ${clean(q.body.split("\n")[0])}`, step: q.step && q.total ? `${q.step} of ${q.total}` : undefined, ask: "question" };
  }
  if (p.status === "error") return { line: `Stopped${p.message ? ` · ${clean(p.message)}` : " with an error"}`, bad: true };
  if (p.status === "working") return { line: clean(p.message) || "Working" };
  if (p.status === "done") return { line: clean(p.reply ?? p.message) || "Finished" };
  return { line: clean(p.message) || "Idle" };
}

function paneSection(p: Pane): Section {
  if (p.archived) return "done";
  if (p.request || p.status === "needs-input") return "need";
  if (p.status === "working") return "work";
  if (p.settled) return "settled";
  if (p.status === "done" || p.status === "error") return "ready";
  return "done";
}

/** Whether a pane is doing something: working, or with a subagent or background shell still running. */
const busy = (p: Pane) => p.status === "working" || !!p.background?.length;

/**
 * Where a task sits. Its stage says it is under way, but a thread that nothing works on yet (just
 * started, no activity) is not "Working": it only counts once an agent really runs.
 */
function taskSection(t: HomeTask, lead: Pane | null, members: Pane[]): Section {
  if (lead?.request || t.stage === "needs-you") return "need";
  const live = t.stage === "planning" || t.stage === "running" || t.stage === "checking";
  if (live && (members.some(busy) || (t.mode === "remote" && !members.length))) return "work";
  if (t.settled && (live || t.stage === "ready")) return "settled";
  if (live) return members.some((p) => p.status === "done" || p.status === "error") ? "ready" : "done";
  if (t.stage === "ready") return "ready";
  return "done";
}

/** Read marks: `key → updatedAt` when it was read. Newer activity makes it unread again. */
export type ReadMarks = Record<string, number>;

/**
 * Every thread as a row: agent panes and Home's tasks, a task's own agents folded into it (they open as
 * its sub-threads). Ready threads you've read move to Done.
 */
export function threadItems(panes: Pane[], read: ReadMarks = {}, pinned: ReadonlySet<string> = new Set()): ThreadItem[] {
  const inTask = new Set<string>();
  const items: ThreadItem[] = [];
  for (const home of panes) {
    if (!home.home || !home.tasks) continue;
    for (const t of home.tasks) {
      const agents = taskAgents(t, home, panes);
      agents.forEach((a) => inTask.add(a.id));
      const orch = taskOrchestratorPane(t, home);
      // The thread that asks something speaks for the task; else its orchestrator or first agent.
      const asking = [orch, ...agents].find((p) => p?.request) ?? null;
      const lead = asking ?? orch ?? agents[0] ?? null;
      const leadLine = lead ? paneLine(lead) : null;
      const section = taskSection(t, lead, [orch, ...agents].filter((p): p is Pane => !!p));
      // Nothing has happened in it yet: say so, not the stage ("Running").
      const fresh = section === "done" && (t.stage === "planning" || t.stage === "running" || t.stage === "checking");
      const failed = t.stage === "failed" || t.stage === "cancelled";
      items.push({
        key: `task:${t.id}`,
        kind: "task",
        pane: lead,
        task: t,
        ws: t.workspace,
        machine: home.machineName,
        title: taskTitle(t),
        provider: lead?.provider ?? "winfer",
        mark: lead ? paneMark(lead) : "winfer",
        updatedAt: Math.max(t.updatedAt, lead?.updatedAt ?? 0),
        section,
        ...(section === "need" && leadLine ? leadLine : { line: clean(t.summary) || (fresh ? "No activity yet" : STAGE_LABEL[t.stage]), bad: failed }),
        path: `/task/${encodeURIComponent(t.id)}`,
        subs: agents.length + (orch ? 1 : 0) - 1,
        pr: [orch, ...agents].find((p) => p?.pr)?.pr ?? null,
      });
    }
  }
  for (const p of panes) {
    if (inTask.has(p.id)) continue;
    items.push({
      key: `pane:${p.id}`,
      kind: "pane",
      pane: p,
      ws: p.home ? "Home" : p.workspace,
      machine: p.machineName,
      title: p.title,
      provider: p.provider,
      mark: paneMark(p),
      updatedAt: p.updatedAt,
      section: paneSection(p),
      ...paneLine(p),
      path: `/pane/${encodeURIComponent(p.id)}`,
      subs: 0,
      pr: p.pr ?? null,
    });
  }
  for (const it of items) {
    if (it.section === "ready" && read[it.key] !== undefined && read[it.key] >= it.updatedAt) it.section = "done";
    if (pinned.has(it.key)) it.pinned = true;
  }
  return items;
}

/** Whether every word of `query` is in the row's title, project, machine or line. */
export function matchesItem(it: ThreadItem, query: string): boolean {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const text = [it.title, it.ws, it.machine, it.line, it.code, it.task?.goal].filter(Boolean).join("\n").toLowerCase();
  return words.every((w) => text.includes(w));
}

export interface Group {
  key: string;
  label: string;
  need?: boolean;
  items: ThreadItem[];
}

const ORDER: Section[] = ["need", "work", "ready", "settled"];
const byRecent = (a: ThreadItem, b: ThreadItem) => Number(!!b.pinned) - Number(!!a.pinned) || b.updatedAt - a.updatedAt;

/**
 * The list's sections: by status (Needs you · Working · Ready · Settled) or by project or machine; Done stays
 * apart (a row at the bottom). `project`: only that project's threads.
 */
export function groupThreads(items: ThreadItem[], by: GroupBy = "status", project: string | null = null): { groups: Group[]; done: ThreadItem[] } {
  const shown = project ? items.filter((it) => it.ws === project) : items;
  const done = shown.filter((it) => it.section === "done").sort(byRecent);
  const open = shown.filter((it) => it.section !== "done");
  if (by === "status")
    return {
      groups: ORDER.map((s) => ({ key: s, label: SECTION_LABEL[s], need: s === "need", items: open.filter((it) => it.section === s).sort(byRecent) })).filter((g) => g.items.length),
      done,
    };
  const keyOf = (it: ThreadItem) => (by === "project" ? it.ws : (it.machine ?? "This computer"));
  const keys = [...new Set(open.map(keyOf))];
  const rank = (it: ThreadItem) => ORDER.indexOf(it.section);
  return {
    groups: keys.map((k) => ({ key: k, label: k, items: open.filter((it) => keyOf(it) === k).sort((a, b) => rank(a) - rank(b) || byRecent(a, b)) })),
    done,
  };
}

/** Projects as the filter lists them: every workspace a thread is in, in first-seen order. */
export const projectsOf = (items: ThreadItem[]) => [...new Set(items.map((it) => it.ws))];

/** The thread belongs to project `w` (by id, or by name and machine for older desktops). */
export const inProject = (it: ThreadItem, w: { id: string; name: string; machine?: string }) =>
  it.pane?.workspaceId === w.id || (it.ws === w.name && it.machine === w.machine);
