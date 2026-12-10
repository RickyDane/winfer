import type { ChangedFile, Form, PlanItem, PhoneMsg, PullRequest, TurnStats } from "../protocol";

/** "18.0k", "940", "1.2M". */
export function tokens(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(1)}M`;
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`;
  return String(Math.round(n));
}

/** "4m 31s", "12s", "1h 5m". */
export function duration(ms: number): string {
  const s = Math.floor(ms / 1000);
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m ${s % 60}s`;
  return `${Math.floor(m / 60)}h ${m % 60}m`;
}

/** The thread's stats line: "4m 31s · 18.0k out · 120 tok/s · 75% cached". */
export function statsLine(s: TurnStats): string {
  return [s.ms != null && s.ms > 0 ? duration(s.ms) : null, `${tokens(s.out)} out`, s.tps ? `${s.tps} tok/s` : null, s.cached > 0 ? `${s.cached}% cached` : null]
    .filter(Boolean)
    .join(" · ");
}

export const planDone = (plan: PlanItem[]) => plan.filter((p) => p.status === "completed").length;

/** "Plan · 2 of 4 done". */
export const planTitle = (plan: PlanItem[]) => `Plan · ${planDone(plan)} of ${plan.length} done`;

/** A PR's chip: its icon, tone and words. */
export function prLook(pr: PullRequest): { icon: "pr" | "prd" | "merge"; tone: "okc" | "warnc" | "badc" | "subc" | ""; word: string } {
  if (pr.state === "merged") return { icon: "merge", tone: "subc", word: "Merged" };
  if (pr.state === "closed") return { icon: "pr", tone: "subc", word: "Closed" };
  const checks = pr.checks === "failed" ? { tone: "badc" as const, word: "Checks failed" } : pr.checks === "running" ? { tone: "warnc" as const, word: "Checks running" } : pr.checks === "passed" ? { tone: "okc" as const, word: "Checks passed" } : null;
  if (pr.state === "draft") return { icon: "prd", tone: checks?.tone ?? "", word: checks ? `Draft · ${checks.word.toLowerCase()}` : "Draft" };
  return { icon: "pr", tone: checks?.tone ?? "", word: checks?.word ?? "Open" };
}

/** The message that sends a whole form's answers (`""`: skipped). */
export function formAnswer(paneId: string, form: Form, answers: (string | null | undefined)[]): PhoneMsg {
  return { t: "answer", paneId, formId: form.id, answers: form.questions.map((_, i) => (answers[i] ?? "").trim()) };
}

/** A changed file's name and folder, for its row. */
export function splitPath(path: string): { name: string; dir: string } {
  const i = path.lastIndexOf("/");
  return i < 0 ? { name: path, dir: "" } : { name: path.slice(i + 1), dir: path.slice(0, i + 1) };
}

/** "+48 −3", "+112", "−40", "binary". */
export function fileDelta(f: ChangedFile): string {
  if (f.binary) return "binary";
  return [f.add ? `+${f.add}` : null, f.del ? `−${f.del}` : null].filter(Boolean).join(" ") || "±0";
}

/** A diff line's look: added, removed, a hunk header or file header, else context. */
export function diffLineKind(line: string): "add" | "del" | "hunk" | "meta" | "" {
  if (line.startsWith("+++") || line.startsWith("---") || line.startsWith("diff --git") || line.startsWith("index ") || line.startsWith("new file") || line.startsWith("deleted file")) return "meta";
  if (line.startsWith("@@")) return "hunk";
  if (line.startsWith("+")) return "add";
  if (line.startsWith("-")) return "del";
  return "";
}
