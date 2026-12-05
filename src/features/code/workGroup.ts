import type { Item } from "./store";

export type DisplayRow =
  | { kind: "item"; index: number; key: string }
  | {
      kind: "work";
      key: string;
      start: number;
      end: number;
      active: boolean;
    }
  | { kind: "working"; key: string }
  /** The folded middle of a finished turn; its rows follow it when expanded. */
  | { kind: "turn"; key: string; ms: number | null; steps: number };

const isWorkItem = (it: Item) => it.kind === "tool" || it.kind === "reasoning";

export interface GroupSummary {
  /** The most recent tool or reasoning step in the group. */
  lastStep: Extract<Item, { kind: "tool" | "reasoning" }> | null;
  toolCount: number;
  failedCount: number;
  stepCount: number;
}

function truncateText(s: string, max: number): string {
  const clean = s.replace(/\s+/g, " ").trim();
  if (clean.length <= max) return clean;
  return `${clean.slice(0, max - 1).trimEnd()}…`;
}

function fileLabel(raw: string): string {
  const first = raw.trim().split(/\s+/)[0] ?? "";
  const base = first.split(/[\\/]/).pop() || first;
  return truncateText(base, 36);
}

function hostLabel(raw: string): string {
  const stripped = raw.trim().replace(/^https?:\/\/(www\.)?/i, "");
  return truncateText(stripped.split("/")[0] || stripped, 36);
}

function capitalizeFirst(s: string): string {
  if (!s) return s;
  const first = Array.from(s)[0];
  return first ? first.toUpperCase() + s.slice(first.length) : s;
}

/** Short, subtle status description for the active compact row (no raw tool chrome). */
export function describeStep(
  step: Extract<Item, { kind: "tool" | "reasoning" }> | null,
): string {
  return capitalizeFirst(describeStepRaw(step));
}

function describeStepRaw(
  step: Extract<Item, { kind: "tool" | "reasoning" }> | null,
): string {
  if (!step) return "Working…";
  if (step.kind === "reasoning") {
    return step.streaming ? "Thinking…" : "Working…";
  }
  const input = (step.input && typeof step.input === "object" ? step.input : null) as Record<
    string,
    unknown
  > | null;
  const desc = typeof input?.description === "string" ? input.description.trim() : "";
  const title = step.title.trim();

  switch (step.name) {
    case "Read": {
      const f = fileLabel(title);
      return f ? `Reading ${f}` : "Reading file";
    }
    case "Edit": {
      const f = fileLabel(title);
      return f ? `Editing ${f}` : "Editing file";
    }
    case "Write": {
      const f = fileLabel(title);
      return f ? `Writing ${f}` : "Writing file";
    }
    case "Grep":
      return title ? `Searching ${truncateText(title, 36)}` : "Searching files";
    case "Glob":
      return title ? `Finding ${truncateText(title, 36)}` : "Finding files";
    case "Bash": {
      if (desc) return truncateText(desc, 48);
      const cmd = title.split("\n")[0]?.trim() || "";
      return cmd ? `Running ${truncateText(cmd, 40)}` : "Running command";
    }
    case "Agent":
      if (desc) return truncateText(desc, 48);
      return title ? `Running agent · ${truncateText(title, 34)}` : "Running subagent";
    case "WebSearch":
      return title ? `Searching web · ${truncateText(title, 34)}` : "Searching the web";
    case "WebFetch": {
      const h = hostLabel(title);
      return h ? `Fetching ${h}` : "Fetching page";
    }
    case "TodoWrite":
    case "UpdatePlan":
      return "Updating plan";
    default: {
      if (desc) return truncateText(desc, 48);
      if (title) return truncateText(title, 48);
      return step.name ? `Running ${truncateText(step.name, 36)}` : "Working…";
    }
  }
}

export function summarizeGroup(items: Item[], start: number, end: number): GroupSummary {
  let lastStep: Extract<Item, { kind: "tool" | "reasoning" }> | null = null;
  let toolCount = 0;
  let failedCount = 0;
  let stepCount = 0;
  for (let i = start; i <= end; i++) {
    const it = items[i];
    if (it.kind === "tool") {
      toolCount++;
      stepCount++;
      if (it.ok === false) failedCount++;
      lastStep = it;
    } else if (it.kind === "reasoning") {
      stepCount++;
      lastStep = it;
    }
  }
  return { lastStep, toolCount, failedCount, stepCount };
}

/**
 * Groups tool calls, thinking, and intermediate assistant steps within each turn into a single
 * collapsible `work` row, leaving user messages, notices, and the final assistant reply top-level.
 */
export function buildDisplayRows(
  items: Item[],
  busy: boolean,
  compactTools: boolean,
): DisplayRow[] {
  if (!compactTools) {
    const out: DisplayRow[] = items.map((it, index) => ({ kind: "item", index, key: it.key }));
    if (busy && items.at(-1)?.kind === "user") {
      out.push({ kind: "working", key: "cw-working" });
    }
    return out;
  }

  const rows: DisplayRow[] = [];
  let i = 0;

  while (i < items.length) {
    if (items[i].kind === "user") {
      rows.push({ kind: "item", index: i, key: items[i].key });
      i++;
      // If the user message is the very last item and the agent is busy, show "Working…".
      if (i === items.length && busy) {
        rows.push({ kind: "working", key: "cw-working" });
      }
      continue;
    }

    // Collect one turn (everything up to the next user item).
    const turnStart = i;
    while (i < items.length && items[i].kind !== "user") i++;
    const turnEnd = i;
    const isLastTurn = turnEnd === items.length;

    const hasWork = items.slice(turnStart, turnEnd).some(isWorkItem);

    if (!hasWork) {
      for (let k = turnStart; k < turnEnd; k++) {
        rows.push({ kind: "item", index: k, key: items[k].key });
      }
      if (isLastTurn && busy) {
        const last = items[turnEnd - 1];
        if (!(last.kind === "text" && last.streaming)) {
          rows.push({ kind: "working", key: "cw-working" });
        }
      }
      continue;
    }

    // Split the turn on `notice` items so warnings/errors are never hidden inside a collapsed group.
    let segStart = turnStart;
    while (segStart < turnEnd) {
      if (items[segStart].kind === "notice") {
        rows.push({ kind: "item", index: segStart, key: items[segStart].key });
        segStart++;
        continue;
      }

      let segEnd = segStart;
      while (segEnd < turnEnd && items[segEnd].kind !== "notice") {
        segEnd++;
      }

      let lastWork = -1;
      for (let k = segStart; k < segEnd; k++) {
        if (isWorkItem(items[k])) lastWork = k;
      }

      if (lastWork < 0) {
        for (let k = segStart; k < segEnd; k++) {
          rows.push({ kind: "item", index: k, key: items[k].key });
        }
      } else {
        // Group from the first item in this segment through its last tool/reasoning step.
        const isTrailingInTurn = isLastTurn && lastWork === segEnd - 1 && segEnd === turnEnd;
        const active = busy && isTrailingInTurn;
        rows.push({
          kind: "work",
          key: `wg-${items[segStart].key}`,
          start: segStart,
          end: lastWork,
          active,
        });
        for (let k = lastWork + 1; k < segEnd; k++) {
          rows.push({ kind: "item", index: k, key: items[k].key });
        }
      }

      segStart = segEnd;
    }
  }

  return rows;
}

/** `12s`, `2m 14s`, `1h 02m`. */
export function turnLabel(ms: number | null, steps: number): string {
  const count = `${steps} ${steps === 1 ? "step" : "steps"}`;
  if (ms === null) return `Worked · ${count}`;
  const s = Math.max(1, Math.floor(ms / 1000));
  const pad = (n: number) => String(n).padStart(2, "0");
  const time = s < 60 ? `${s}s` : s < 3600 ? `${Math.floor(s / 60)}m ${pad(s % 60)}s` : `${Math.floor(s / 3600)}h ${pad(Math.floor((s % 3600) / 60))}m`;
  return `Worked for ${time} · ${count}`;
}

/** Splits a work group that holds the turn's answer (more work followed it) around it. */
function splitAt(items: Item[], row: DisplayRow, answer: number): DisplayRow[] {
  if (row.kind !== "work" || answer < row.start || answer > row.end) return [row];
  const part = (start: number, end: number): DisplayRow[] => {
    if (start > end) return [];
    if (items.slice(start, end + 1).some(isWorkItem))
      return [{ kind: "work", key: `wg-${items[start].key}`, start, end, active: false }];
    return items.slice(start, end + 1).map((it, i) => ({ kind: "item", index: start + i, key: it.key }));
  };
  return [
    ...part(row.start, answer - 1),
    { kind: "item", index: answer, key: items[answer].key },
    ...part(answer + 1, row.end),
  ];
}

/**
 * Folds each finished turn: after a user message only the final assistant text, errors and any
 * notices after that text stay; the rest goes under one `turn` row, followed by all of it again
 * when its key is in `expanded`. A running turn (including what was steered into it) is left as is.
 */
export function collapseTurns(
  items: Item[],
  rows: DisplayRow[],
  busy: boolean,
  ends: Record<string, number>,
  expanded: ReadonlySet<string>,
): DisplayRow[] {
  const isUser = (r: DisplayRow) => r.kind === "item" && items[r.index].kind === "user";
  const lastUser = items.reduce((last, it, i) => (it.kind === "user" ? i : last), -1);
  const out: DisplayRow[] = [];
  let r = 0;
  while (r < rows.length) {
    const head = rows[r++];
    out.push(head);
    if (head.kind !== "item") continue;
    const user = items[head.index];
    if (user.kind !== "user") continue;
    let body: DisplayRow[] = [];
    while (r < rows.length && !isUser(rows[r])) body.push(rows[r++]);
    const end = ends[user.key];
    if (busy && (head.index === lastUser || (end === undefined && user.at > 0))) {
      out.push(...body);
      continue;
    }
    let answer = -1;
    for (let i = head.index + 1; i < items.length && items[i].kind !== "user"; i++) {
      const it = items[i];
      if (it.kind === "text" && it.text.trim()) answer = i;
    }
    body = body.flatMap((row) => splitAt(items, row, answer));
    const stays = (row: DisplayRow) => {
      if (row.kind !== "item") return false;
      const it = items[row.index];
      return row.index === answer || (it.kind === "notice" && (it.tone === "error" || (answer >= 0 && row.index > answer)));
    };
    let folded = 0;
    let steps = 0;
    for (const row of body) {
      if (stays(row) || (row.kind !== "item" && row.kind !== "work")) continue;
      const covered = row.kind === "item" ? [items[row.index]] : items.slice(row.start, row.end + 1);
      folded += covered.length;
      steps += covered.filter(isWorkItem).length;
    }
    if (!folded) {
      out.push(...body);
      continue;
    }
    const key = `turn-${user.key}`;
    const open = expanded.has(key);
    const ms = end !== undefined && user.at > 0 ? Math.max(0, end - user.at) : null;
    out.push({ kind: "turn", key, ms, steps: steps || folded });
    out.push(...body.filter((row) => open || stays(row)));
  }
  return out;
}

/**
 * When each not yet settled user message's turn ended: a message steered into the turn closes the
 * one before it, the last one ends `now` (again after a follow-up turn).
 */
export function settleTurns(items: Item[], ends: Record<string, number>, now: number): Record<string, number> {
  const out = { ...ends };
  let next = now;
  let last = true;
  for (let i = items.length - 1; i >= 0; i--) {
    const it = items[i];
    if (it.kind !== "user") continue;
    if (it.at === 0 || (!last && it.key in out)) break;
    out[it.key] = next;
    next = it.at;
    last = false;
  }
  return out;
}
