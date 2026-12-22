// Compacted tool call grouping and step descriptions — port of native-gpui's
// `code_view.rs` (`build_display_rows`, `describe_step`).
import { useSyncExternalStore } from "react";
import type { Message } from "../protocol";

const stripToolPrefix = (tool: string | undefined, text: string) =>
  tool && text.toLowerCase().startsWith(`${tool.toLowerCase()} `) ? text.slice(tool.length + 1) : text;

/** A finished `visualize`, `show_image` or `show_html` call: drawn as a row of its own, never folded into a run of tools. */
export const isReport = (m: Message) => m.role === "tool" && (!!m.report || !!m.media) && m.state !== "failed";

export type DisplayRow =
  | { kind: "msg"; msg: Message }
  | { kind: "tools"; key: string; msgs: Message[] }
  | { kind: "work-group"; key: string; msgs: Message[]; active: boolean; thinking: boolean }
  /** The folded middle of a finished turn; its rows follow it when expanded. */
  | { kind: "turn"; key: string; ms: number | null; steps: number };

function truncateChars(s: string, max: number): string {
  const clean = s.trim().replace(/\s+/g, " ");
  const chars = [...clean];
  if (chars.length <= max) return clean;
  let out = chars.slice(0, Math.max(0, max - 1)).join("");
  while (out.endsWith(" ")) out = out.slice(0, -1);
  return `${out}…`;
}

function fileLabel(raw: string): string {
  const first = raw.trim().split(/\s+/)[0] ?? "";
  const parts = first.split(/[/\\]/);
  const base = parts[parts.length - 1] ?? first;
  return truncateChars(base, 36);
}

/** `fileLabel` for an edit's title, which lists every file of a batch: "server.js +1". */
function editLabel(title: string): string {
  const files = title.split(", ");
  const first = fileLabel(files[0] ?? "");
  return files.length > 1 ? `${first} +${files.length - 1}` : first;
}

function hostLabel(raw: string): string {
  const stripped = raw
    .trim()
    .replace(/^https?:\/\//i, "")
    .replace(/^www\./i, "");
  const host = stripped.split("/")[0] ?? stripped;
  return truncateChars(host, 36);
}

function capitalizeFirst(s: string): string {
  if (!s) return s;
  const [first, ...rest] = [...s];
  return first.toUpperCase() + rest.join("");
}

/** Short, subtle status description for the active compact row (port of `describe_step`). */
export function describeStep(step: Message | null, thinking = false): string {
  return capitalizeFirst(describeStepRaw(step, thinking));
}

function describeStepRaw(step: Message | null, thinking: boolean): string {
  if (thinking) return "Thinking…";
  if (!step) return "Working…";
  if (step.role === "thinking") return "Thinking…";
  if (step.role !== "tool") return "Working…";

  const name = (step.tool ?? "").trim();
  const desc = (step.desc ?? "").trim();
  const title = stripToolPrefix(step.tool, step.text).trim();
  const lower = name.toLowerCase();

  switch (lower) {
    case "read":
    case "ls":
    case "list": {
      const f = fileLabel(title);
      return f ? `Reading ${f}` : "Reading file";
    }
    case "edit":
    case "multiedit":
    case "notebookedit": {
      const f = editLabel(title);
      return f ? `Editing ${f}` : "Editing file";
    }
    case "write": {
      const f = fileLabel(title);
      return f ? `Writing ${f}` : "Writing file";
    }
    case "grep":
      return title ? `Searching ${truncateChars(title, 36)}` : "Searching files";
    case "glob":
    case "find":
      return title ? `Finding ${truncateChars(title, 36)}` : "Finding files";
    case "bash":
    case "shell":
    case "powershell": {
      if (desc) return truncateChars(desc, 48);
      const cmd = (title.split("\n")[0] ?? "").trim();
      return cmd ? `Running ${truncateChars(cmd, 40)}` : "Running command";
    }
    case "agent":
    case "task":
      if (desc) return truncateChars(desc, 48);
      return title ? `Running agent · ${truncateChars(title, 34)}` : "Running subagent";
    case "websearch":
    case "codesearch":
      return title ? `Searching web · ${truncateChars(title, 34)}` : "Searching the web";
    case "webfetch":
    case "fetch": {
      const h = hostLabel(title);
      return h ? `Fetching ${h}` : "Fetching page";
    }
    case "todowrite":
    case "updateplan":
    case "todos":
    case "taskcreate":
    case "taskupdate":
      return "Updating plan";
    case "askuserquestion":
    case "question":
      return "Asking a question";
    case "exitplanmode":
      return "Presenting plan";
    case "background":
      return title ? truncateChars(title, 48) : "Managing background task";
    default:
      if (lower.endsWith(" · visualize") || lower === "visualize") {
        return title ? `Visualizing ${truncateChars(title, 36)}` : "Creating visualization";
      }
      if (desc) return truncateChars(desc, 48);
      if (title) return truncateChars(title, 48);
      if (name) return `Running ${truncateChars(name, 36)}`;
      return "Working…";
  }
}

/**
 * Groups transcript messages into display rows, matching `native-gpui`'s `build_display_rows`:
 * - When `compactTools` is false: consecutive tool calls stay in a flat `tools` run.
 * - When `compactTools` is true: each run of tool calls between text messages in a turn becomes a
 *   `work-group`, except a finished 1-tool run which shows directly. A trailing run while the
 *   agent is working stays an active `work-group` (even with 1 step) and suppresses a duplicate
 *   bottom `WorkingRow`.
 */
export function buildDisplayRows(
  messages: Message[],
  busy: boolean,
  thinking: boolean,
  compactTools: boolean,
): { rows: DisplayRow[]; hasLiveGroup: boolean } {
  if (!compactTools) {
    const rows: DisplayRow[] = [];
    for (const msg of messages) {
      const last = rows[rows.length - 1];
      if (msg.role === "tool" && !isReport(msg)) {
        if (last?.kind === "tools") last.msgs.push(msg);
        else rows.push({ kind: "tools", key: `t-${msg.id}`, msgs: [msg] });
      } else {
        rows.push({ kind: "msg", msg });
      }
    }
    return { rows, hasLiveGroup: false };
  }

  const rows: DisplayRow[] = [];
  let i = 0;
  while (i < messages.length) {
    if (messages[i].role === "user") {
      rows.push({ kind: "msg", msg: messages[i] });
      i++;
      continue;
    }

    const turnStart = i;
    while (i < messages.length && messages[i].role !== "user") i++;
    const turnEnd = i;
    const isLastTurn = turnEnd === messages.length;

    let k = turnStart;
    while (k < turnEnd) {
      if (messages[k].role !== "tool" || isReport(messages[k])) {
        rows.push({ kind: "msg", msg: messages[k] });
        k++;
        continue;
      }
      const start = k;
      while (k < turnEnd && messages[k].role === "tool" && !isReport(messages[k])) k++;
      const slice = messages.slice(start, k);
      const active = busy && isLastTurn && k === turnEnd;
      if (slice.length === 1 && !active) {
        rows.push({ kind: "tools", key: `t-${slice[0].id}`, msgs: slice });
      } else {
        rows.push({
          kind: "work-group",
          key: `wg-${slice[0].id}`,
          msgs: slice,
          active,
          thinking: active && thinking,
        });
      }
    }
  }

  const last = rows[rows.length - 1];
  const hasLiveGroup = last?.kind === "work-group" && last.active;
  return { rows, hasLiveGroup };
}

/** Label for a finished compacted work group: `"4 tool calls"`. */
export function workGroupSummary(msgs: Message[]): string {
  return `${msgs.length} ${msgs.length === 1 ? "tool call" : "tool calls"}`;
}

/** `Worked for 2m 14s · 12 steps`. */
export function turnLabel(ms: number | null, steps: number): string {
  const count = `${steps} ${steps === 1 ? "step" : "steps"}`;
  if (ms === null) return `Worked · ${count}`;
  const s = Math.max(1, Math.floor(ms / 1000));
  const pad = (n: number) => String(n).padStart(2, "0");
  const time = s < 60 ? `${s}s` : s < 3600 ? `${Math.floor(s / 60)}m ${pad(s % 60)}s` : `${Math.floor(s / 3600)}h ${pad(Math.floor((s % 3600) / 60))}m`;
  return `Worked for ${time} · ${count}`;
}

const rowMsgs = (r: DisplayRow): Message[] => (r.kind === "msg" ? [r.msg] : r.kind === "turn" ? [] : r.msgs);

/**
 * Folds each finished turn: after a user message only the final assistant text and any notices
 * after it stay; the rest goes under one `turn` row, followed by all of it again when its key is
 * in `expanded`. The running turn is left as it is.
 */
export function collapseTurns(rows: DisplayRow[], busy: boolean, expanded: ReadonlySet<string>): DisplayRow[] {
  const isUser = (r: DisplayRow) => r.kind === "msg" && r.msg.role === "user";
  const lastUser = rows.reduce((last, r, i) => (isUser(r) ? i : last), -1);
  const out: DisplayRow[] = [];
  let i = 0;
  while (i < rows.length) {
    const at = i;
    const head = rows[i++];
    out.push(head);
    if (head.kind !== "msg" || head.msg.role !== "user") continue;
    const user = head.msg;
    const body: DisplayRow[] = [];
    while (i < rows.length && !isUser(rows[i])) body.push(rows[i++]);
    if (busy && (at === lastUser || user.live)) {
      out.push(...body);
      continue;
    }
    let answer = -1;
    body.forEach((r, j) => {
      if (r.kind === "msg" && r.msg.role === "assistant" && !r.msg.report && r.msg.text.trim()) answer = j;
    });
    // Reports the user asked for stay out of the fold, in place.
    const stays = body.map(
      (r, j) =>
        j === answer ||
        (r.kind === "msg" && isReport(r.msg)) ||
        (answer >= 0 && j > answer && r.kind === "msg" && r.msg.role === "notice"),
    );
    const folded = body.filter((_, j) => !stays[j]).flatMap(rowMsgs);
    if (!folded.length) {
      out.push(...body);
      continue;
    }
    const key = `turn-${user.id}`;
    const open = expanded.has(key);
    // Session files don't say when a turn ended: its last timestamp then.
    const end = user.ended ?? Math.max(0, ...body.flatMap(rowMsgs).map((m) => m.ended ?? m.ts ?? 0));
    const ms = user.ts && end > user.ts ? end - user.ts : null;
    const steps = folded.filter((m) => m.role === "tool").length || folded.length;
    out.push({ kind: "turn", key, ms, steps });
    out.push(...body.filter((_, j) => open || stays[j]));
  }
  return out;
}

/* ---------- Phone-side preference (defaults to desktop's compactTools setting) ---------- */
const PREF_KEY = "winfer.compactTools";
const listeners = new Set<() => void>();

function readOverride(): boolean | null {
  try {
    const v = localStorage.getItem(PREF_KEY);
    if (v === "true") return true;
    if (v === "false") return false;
  } catch {
    /* private mode / node test */
  }
  return null;
}

let cachedOverride: boolean | null = readOverride();

export function setCompactToolsOverride(value: boolean) {
  cachedOverride = value;
  try {
    localStorage.setItem(PREF_KEY, value ? "true" : "false");
  } catch {
    /* private mode */
  }
  listeners.forEach((fn) => fn());
}

const subscribe = (fn: () => void) => {
  listeners.add(fn);
  return () => void listeners.delete(fn);
};

export function useCompactTools(desktopDefault: boolean): boolean {
  const override = useSyncExternalStore(subscribe, () => cachedOverride, () => null);
  return override ?? desktopDefault;
}
