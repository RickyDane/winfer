import { ago, go, haptic } from "../hooks";
import type { HomeTask, Pane } from "../protocol";
import { STAGE_LABEL, taskAgents, taskHow, taskOpen } from "./tasks";

/** Each Home's task list. Tapping any task opens its full task view. */
export function HomeTasks({ homes, panes }: { homes: Pane[]; panes: Pane[] }) {
  const tap = (t: HomeTask) => {
    haptic(6);
    go(`/task/${encodeURIComponent(t.id)}`);
  };

  return (
    <>
      {homes.map((h) => {
        // With several desktops each list says whose it is.
        const whose = homes.length > 1 && h.machineName;
        return (
          <section key={h.id} className="list-group">
            <h2 className="label">
              {whose ? `Tasks · ${h.machineName}` : "Tasks"}
              {h.tasks && <span>{h.tasks.filter(taskOpen).length}</span>}
            </h2>
            {!h.tasks ? (
              <p className="group-foot">Update winfer on your computer to see Home's tasks here.</p>
            ) : !h.tasks.length ? (
              <p className="group-foot">Ask Home for something to build: it becomes a task here.</p>
            ) : (
              <div className="task-list">
                {h.tasks.map((t) => (
                  <button key={t.id} className="task" data-done={!taskOpen(t) || undefined} onClick={() => tap(t)}>
                    <span className="task-top">
                      <span className="task-n">Task {t.number}</span>
                      <span className="task-stage" data-stage={t.stage}>
                        {STAGE_LABEL[t.stage] ?? t.stage}
                      </span>
                      {["planning", "running", "checking"].includes(t.stage) && <span className="spinner" aria-hidden />}
                      <span className="time">{ago(t.updatedAt)}</span>
                    </span>
                    <span className="task-goal">{t.goal}</span>
                    <span className="card-meta">
                      <span className="ws">{t.workspace}</span>
                      <span className="sep">·</span>
                      <span className="prov">{taskHow(t, taskAgents(t, h, panes).length)}</span>
                    </span>
                    {t.summary && <span className="task-summary">{t.summary}</span>}
                  </button>
                ))}
              </div>
            )}
          </section>
        );
      })}
    </>
  );
}
