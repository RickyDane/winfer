import type { HomeTask, Pane, PaneRequest, PullRequest } from "../protocol";
import { paneMark } from "./mark";
import { STAGE_LABEL, taskAgents, taskOpen, taskOrchestratorPane, taskTitle } from "../screens/tasks";

/** Where a thread sits, as in the desktop's sidebar. "home": a Home orchestrator that neither works nor asks. */
export type Section = "need" | "work" | "ready" | "settled" | "archived" | "home";
export const SECTION_LABEL: Record<Section, string> = { need: "Needs you", work: "Working", ready: "Ready", settled: "Settled", archived: "Archived", home: "Home" };
export type GroupBy = "status" | "project" | "machine";

/** One row of the Threads list: an agent pane, or one of Home's tasks (its agents become its sub-threads). */
export interface ThreadItem {
  key: string;
  kind: "pane" | "task";
  /** A computer's Home orchestrator: it has a tab of its own, not a row among the threads. */
  home?: boolean;
  /** The pane the row's actions go to (a task's orchestrator or first agent). */
  pane: Pane | null;
  /** Its agents' pane ids (a fork's orchestrator isn't one): what archiving it archives. */
  agents: string[];
  task?: HomeTask;
  ws: string;
  machine?: string;
  /** That machine's id (with several paired). */
  machineId?: string;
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
  return { line: clean(p.message) || (p.status === "needs-input" ? "Needs your input" : "Idle") };
}

const asks = (p: Pane) => !!p.request || p.status === "needs-input";

function paneSection(p: Pane): Section {
  if (p.archived) return "archived";
  if (asks(p)) return "need";
  if (p.status === "working") return "work";
  if (p.home) return "home";
  return p.settled ? "settled" : "ready";
}

/** Whether a pane is doing something: working, or with a subagent or background shell still running. */
const busy = (p: Pane) => p.status === "working" || !!p.background?.length;

/** Under way by its stage, whether or not an agent runs right now. */
const live = (t: HomeTask) => t.stage === "planning" || t.stage === "running" || t.stage === "checking";

/** An open fork's orchestrator can't be archived, so its thread can't be either. */
const openFork = (t: HomeTask) => t.mode === "fork" && taskOpen(t);

/**
 * Where a task sits. Its stage says it is under way, but a thread that nothing works on yet (just
 * started, no activity) is not "Working": it only counts once an agent really runs. Archived: all its
 * agents are. Merged and cancelled ones are settled, unless something of theirs still asks.
 */
function taskSection(t: HomeTask, orch: Pane | null, agents: Pane[]): Section {
  if (agents.length && agents.every((p) => p.archived) && !openFork(t)) return "archived";
  const members = [orch, ...agents].filter((p): p is Pane => !!p && !p.archived);
  if (t.stage === "needs-you" || members.some(asks)) return "need";
  if (!taskOpen(t)) return "settled";
  if (members.some(busy) || (live(t) && t.mode === "remote" && !agents.length)) return "work";
  return t.settled ? "settled" : "ready";
}

/** Whether the user can settle the thread, or bring it back: not a shell, Home, a closed task or one another machine runs. */
export const canSettle = (it: ThreadItem): boolean =>
  (it.section === "ready" || it.section === "settled") && !it.home && (it.task ? taskOpen(it.task) && it.task.mode !== "remote" : !!it.provider);

/** Whether the thread can go to the archive or come back from it. */
export const canArchive = (it: ThreadItem): boolean => it.agents.length > 0 && !it.home && !(it.task && openFork(it.task));

/**
 * Every thread as a row: agent panes and Home's tasks, a task's own agents folded into it (they open as
 * its sub-threads). The Home orchestrators are rows too (`home`).
 */
export function threadItems(panes: Pane[], pinned: ReadonlySet<string> = new Set()): ThreadItem[] {
  const inTask = new Set<string>();
  const items: ThreadItem[] = [];
  for (const home of panes) {
    if (!home.home || !home.tasks) continue;
    for (const t of home.tasks) {
      const agents = taskAgents(t, home, panes);
      agents.forEach((a) => inTask.add(a.id));
      const orch = taskOrchestratorPane(t, home);
      // The thread that asks something speaks for the task; else its orchestrator or first agent.
      const asking = [orch, ...agents].find((p) => p && !p.archived && asks(p)) ?? null;
      const lead = asking ?? orch ?? agents.find((a) => !a.archived) ?? agents[0] ?? null;
      const leadLine = lead ? paneLine(lead) : null;
      const section = taskSection(t, orch, agents);
      // Nothing has happened in it yet: say so, not the stage ("Running").
      const fresh = section === "ready" && live(t) && ![orch, ...agents].some((p) => p?.status === "done" || p?.status === "error");
      const failed = t.stage === "failed" || t.stage === "cancelled";
      items.push({
        key: `task:${t.id}`,
        kind: "task",
        pane: lead,
        agents: agents.map((a) => a.id),
        task: t,
        ws: t.workspace,
        machine: home.machineName,
        machineId: home.machine,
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
      home: !!p.home,
      pane: p,
      agents: [p.id],
      ws: p.home ? "Home" : p.workspace,
      machine: p.machineName,
      machineId: p.machine,
      title: p.title,
      provider: p.provider,
      mark: paneMark(p),
      updatedAt: p.updatedAt,
      section: paneSection(p),
      ...paneLine(p),
      path: `/${p.home ? "home" : "pane"}/${encodeURIComponent(p.id)}`,
      subs: 0,
      pr: p.pr ?? null,
    });
  }
  for (const it of items) if (pinned.has(it.key)) it.pinned = true;
  return items;
}

/** Whether every word of `query` is in the row's title, project, machine or line. */
export function matchesItem(it: ThreadItem, query: string): boolean {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const text = [it.title, it.ws, it.machine, it.line, it.code, it.task?.goal].filter(Boolean).join("\n").toLowerCase();
  return words.every((w) => text.includes(w));
}

export interface Group {
  /** Also what its open or closed state is kept under (`ui/sections.ts`). */
  key: string;
  label: string;
  need?: boolean;
  /** Settled and archived threads. */
  quiet?: boolean;
  items: ThreadItem[];
}

const LIVE: Section[] = ["need", "work", "ready"];
const QUIET: Section[] = ["settled", "archived"];
const byRecent = (a: ThreadItem, b: ThreadItem) => Number(!!b.pinned) - Number(!!a.pinned) || b.updatedAt - a.updatedAt;

/**
 * The list's sections: live threads by status (Needs you · Working · Ready) or by project or machine, then
 * Settled and Archived in every grouping, as on the desktop. `project`: only that project's threads.
 * The Home orchestrators aren't in it (see `homesOf`).
 */
export function groupThreads(items: ThreadItem[], by: GroupBy = "status", project: string | null = null): Group[] {
  const shown = items.filter((it) => !it.home && (!project || it.ws === project));
  const section = (s: Section): Group => ({ key: s, label: SECTION_LABEL[s], need: s === "need", quiet: QUIET.includes(s), items: shown.filter((it) => it.section === s).sort(byRecent) });
  const quiet = QUIET.map(section).filter((g) => g.items.length);
  if (by === "status") return [...LIVE.map(section).filter((g) => g.items.length), ...quiet];
  const open = shown.filter((it) => LIVE.includes(it.section));
  const keyOf = (it: ThreadItem) => (by === "project" ? it.ws : (it.machine ?? "This computer"));
  const rank = (it: ThreadItem) => LIVE.indexOf(it.section);
  const named = [...new Set(open.map(keyOf))].map((k) => ({
    key: `${by}:${k}`,
    label: k,
    items: open.filter((it) => keyOf(it) === k).sort((a, b) => rank(a) - rank(b) || byRecent(a, b)),
  }));
  return [...named, ...quiet];
}

/** The Home orchestrators, one per computer (servers have none). */
export const homesOf = (items: ThreadItem[]) => items.filter((it) => it.home);

/** Projects as the filter lists them: every workspace a thread is in, in first-seen order. */
export const projectsOf = (items: ThreadItem[]) => [...new Set(items.filter((it) => !it.home).map((it) => it.ws))];

/** The thread belongs to project `w` (by id, or by name and machine for older desktops). */
export const inProject = (it: ThreadItem, w: { id: string; name: string; machine?: string }) =>
  it.pane?.workspaceId === w.id || (it.ws === w.name && it.machine === w.machine);
