import type { PlanItem, PullRequest } from "../protocol";
import { I } from "./icons";
import { planTitle, prLook } from "./extras";

/** The mockup's PR link tone: checks passed / running / failed, merged, draft. */
export function prKind(pr: PullRequest): "ok" | "run" | "bad" | "merged" | "draft" | "" {
  if (pr.state === "merged") return "merged";
  if (pr.state === "draft") return "draft";
  if (pr.state === "closed") return "";
  return pr.checks === "passed" ? "ok" : pr.checks === "running" ? "run" : pr.checks === "failed" ? "bad" : "";
}

/** `#412` with its state's colour (feature `pr`). */
export function PrChip({ pr }: { pr: PullRequest }) {
  const look = prLook(pr);
  return (
    <span className={`prl ${prKind(pr)}`} title={`Pull request #${pr.number}: ${look.word}`}>
      <I n={pr.state === "merged" ? "merge" : "pr"} />#{pr.number}
    </span>
  );
}

/** The agent's plan with each item's state (feature `plan`). */
export function PlanBlock({ plan }: { plan: PlanItem[] }) {
  const current = plan.findIndex((p) => p.status === "in_progress");
  return (
    <div className="planb" aria-label="Plan">
      <div className="ph">
        <I n="list" s="xs" />
        {planTitle(plan)}
      </div>
      {plan.map((p, i) => {
        const done = p.status === "completed";
        const cur = i === current;
        return (
          <div key={i} className={`pl${done ? " done" : ""}`}>
            <span className={`box${done ? " done" : cur ? " cur" : ""}`} />
            <span>{p.text}</span>
          </div>
        );
      })}
    </div>
  );
}
