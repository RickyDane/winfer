import { useEffect, useState } from "react";
import type { DesktopClient } from "../client";
import { ago, go, haptic, replaceRoute, useClient, useTick } from "../hooks";
import { forMachine } from "../multi";
import { ConnNotice, Icon, STATUS_LABEL, type IconName } from "./common";
import { hasPanel } from "./Panel";
import { BgChip, Thread, type ThreadPicker } from "./Thread";
import { STAGE_LABEL, findTask, noAgentsNote, resolveTaskThread, taskOpen, taskThreads, taskTitle } from "./tasks";

/** Full task view mirroring desktop Home's `render_task_chat`: task header, thread switcher, and live chat or inline status. */
export function TaskView({ client, taskId, pickedPaneId }: { client: DesktopClient; taskId: string; pickedPaneId?: string }) {
  const state = useClient(client);
  useTick(30_000);
  const found = findTask(state.panes, taskId);
  const task = found?.task ?? null;
  const home = found?.home ?? null;
  const threads = task && home ? taskThreads(task, home, state.panes) : [];
  const active = task && home ? resolveTaskThread(task, home, state.panes, pickedPaneId) : null;

  const [picker, setPicker] = useState<ThreadPicker>(null);
  useEffect(() => {
    setPicker(null);
  }, [active?.id]);

  const link = forMachine(state, active?.pane.machine ?? home?.machine);
  const back = () => {
    haptic(5);
    go("/home");
  };

  const selectThread = (paneId: string) => {
    if (!task || paneId === active?.id) return;
    haptic(6);
    replaceRoute(`/task/${encodeURIComponent(task.id)}/${encodeURIComponent(paneId)}`);
  };

  // Machine badge: remote task's target machine, or Home's machine when several are paired.
  const machineLabel = task
    ? task.mode === "remote"
      ? task.machine
      : state.machines.length > 1
        ? home?.machineName
        : null
    : null;

  const emptyIcon: IconName = !task
    ? "dashed"
    : task.mode === "remote"
      ? "laptop"
      : task.stage === "merged"
        ? "check"
        : task.stage === "failed"
          ? "alert"
          : task.mode === "fork"
            ? "sparkle"
            : "dashed";

  const singleStatusLabel = (() => {
    if (!task || threads.length !== 1 || !active) return null;
    if (active.kind === "orchestrator" && active.status === "idle") return "Orchestrator";
    const statusLabel = STATUS_LABEL[active.status];
    const stageLabel = STAGE_LABEL[task.stage] ?? task.stage;
    if (statusLabel === stageLabel) return null;
    if (task.stage === "failed" && active.status === "error") return null;
    return statusLabel;
  })();

  return (
    <div className="screen thread task-screen">
      <header className="pane-head task-head">
        <button className="icon-btn" aria-label="Back to Home" onClick={back}>
          <Icon name="back" size={19} />
        </button>
        <div className="pane-title">
          {task ? (
            <>
              <b className="task-head-title">
                <span className="task-head-n">Task {task.number} · </span>
                {taskTitle(task)}
              </b>
              <span className="pane-meta">
                <span className="task-stage" data-stage={task.stage}>
                  {STAGE_LABEL[task.stage] ?? task.stage}
                </span>
                <span className="chip-ws">{task.workspace}</span>
                {machineLabel && <span className="meta-item">{machineLabel}</span>}
                {singleStatusLabel && active && (
                  <span className="meta-status" data-status={active.status}>
                    {singleStatusLabel}
                  </span>
                )}
              </span>
            </>
          ) : (
            <>
              <b>Task</b>
              <span className="pane-meta">{state.panes.length ? "Task no longer in Home" : "Loading…"}</span>
            </>
          )}
        </div>
        {active?.pane.background?.length ? <BgChip items={active.pane.background} open={picker === "bg"} onOpen={() => setPicker("bg")} /> : null}
        {active && hasPanel(state, active.pane) && (
          <button className="icon-btn panel-btn" aria-label="Side panel" title="Side panel" data-on={picker === "panel" || undefined} onClick={() => (haptic(5), setPicker("panel"))}>
            <Icon name="panel" size={18} />
          </button>
        )}
        {active && (
          <button className="icon-btn" aria-label="More" onClick={() => (haptic(5), setPicker("menu"))}>
            <Icon name="more" size={18} />
          </button>
        )}
      </header>

      {threads.length > 1 && (
        <nav className="task-switcher" aria-label="Task threads">
          {threads.map((th) => {
            const on = th.id === active?.id;
            return (
              <button
                key={th.id}
                type="button"
                className="task-tab"
                data-on={on || undefined}
                data-status={th.status}
                aria-pressed={on}
                onClick={() => selectThread(th.id)}
              >
                <span className="task-tab-dot" data-status={th.status} aria-hidden />
                <span className="task-tab-label">{th.label}</span>
                {th.needsInput && <span className="task-tab-badge" data-tone="warn">Needs you</span>}
                {!th.needsInput && th.status === "error" && <span className="task-tab-badge" data-tone="danger">Error</span>}
                {!th.needsInput && th.status === "working" && <span className="spinner" aria-hidden />}
              </button>
            );
          })}
        </nav>
      )}

      {task && active ? (
        <Thread
          key={active.id}
          client={client}
          paneId={active.id}
          paneOverride={active.pane}
          embedded
          picker={picker}
          onPicker={setPicker}
          backTo="/home"
          isTaskOrchestrator={active.kind === "orchestrator"}
        />
      ) : (
        <div className="scroll">
          <div className="transcript">
            <ConnNotice state={link} onRetry={() => client.reconnect()} />
            {!task ? (
              !state.panes.length ? (
                <div className="loading" aria-label="Loading">
                  <span className="spinner" /> Loading task…
                </div>
              ) : (
                <div className="task-empty">
                  <span className="task-empty-icon">
                    <Icon name="dashed" size={20} />
                  </span>
                  <h2>Task not found</h2>
                  <p className="task-empty-note">This task is no longer in Home.</p>
                  <button className="btn" onClick={back}>
                    Back to Home
                  </button>
                </div>
              )
            ) : (
              <div className="task-empty" data-done={!taskOpen(task) || undefined}>
                <span className="task-empty-icon" data-stage={task.stage}>
                  <Icon name={emptyIcon} size={20} />
                </span>
                <h2>{task.goal}</h2>
                {task.summary && <p className="task-empty-summary">{task.summary}</p>}
                <p className="task-empty-note">{noAgentsNote(task)}</p>
                <div className="task-empty-meta">
                  <span className="chip-ws">{task.workspace}</span>
                  {task.machine && <span className="meta-item">{task.machine}</span>}
                  {task.updatedAt > 0 && <span className="time">Updated {ago(task.updatedAt)}</span>}
                </div>
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
