import type { DesktopClient } from "../client";
import { go, useClient, useTick } from "../hooks";
import { Empty, Hdr } from "../ui/kit";
import { paneMark } from "../ui/mark";
import { parseQuestion } from "../ui/threadList";
import { STAGE_LABEL, findTask, noAgentsNote, resolveTaskThread, taskThreads, taskTitle } from "./tasks";
import { Thread, type SubThread } from "./Thread";

/**
 * One of Home's tasks, as a thread: its orchestrator (or first agent) full screen, the task's other
 * threads as sub-thread rows inside it. A sub-thread opens full screen too, with the task above it.
 */
export function TaskView({ client, taskId, pickedPaneId }: { client: DesktopClient; taskId: string; pickedPaneId?: string }) {
  const state = useClient(client);
  useTick(30_000);
  const found = findTask(state.panes, taskId);
  const task = found?.task ?? null;
  const home = found?.home ?? null;
  const threads = task && home ? taskThreads(task, home, state.panes) : [];
  const active = task && home ? resolveTaskThread(task, home, state.panes, pickedPaneId) : null;

  if (!task || !home)
    return (
      <>
        <Hdr back="/" t="Task" />
        <Empty i="msg" t={state.panes.length ? "This task is no longer in Home" : "Loading…"} p={state.panes.length ? "It was merged, cancelled or cleared on your computer." : undefined} />
      </>
    );
  if (!active)
    return (
      <>
        <Hdr back="/" t={taskTitle(task)} s={`${task.workspace} · ${STAGE_LABEL[task.stage]}`} />
        <Empty i={task.mode === "remote" ? "laptop" : "msg"} t={`Task ${task.number} · ${STAGE_LABEL[task.stage]}`} p={noAgentsNote(task)} />
      </>
    );

  const lead = resolveTaskThread(task, home, state.panes);
  const isLead = active.id === lead?.id;
  const open = (id: string) => go(`/task/${encodeURIComponent(task.id)}/${encodeURIComponent(id)}`);
  const subs: SubThread[] = isLead
    ? threads
        .filter((t) => t.id !== active.id)
        .map((t) => ({
          id: t.id,
          label: t.label,
          mark: paneMark(t.pane),
          model: t.pane.config?.label ?? null,
          status: t.status,
          ask: t.needsInput,
          line: t.pane.request ? (
            <>
              <span className="warnc">{t.pane.request.kind === "approval" ? "Wants to run:" : "Asks:"}</span> {parseQuestion(t.pane.request.text).body.split("\n")[0]}
            </>
          ) : (
            t.detail ?? (t.status === "done" ? "Done" : t.status === "working" ? "Working" : "Idle")
          ),
          onOpen: () => open(t.id),
        }))
    : [];
  const where = [task.mode === "remote" ? task.machine : state.machines.length > 1 ? home.machineName : null, task.workspace].filter(Boolean).join(" · ");
  return (
    <Thread
      key={active.id}
      client={client}
      paneId={active.id}
      paneOverride={active.kind === "orchestrator" && task.mode === "fork" ? active.pane : undefined}
      title={isLead ? taskTitle(task) : active.label}
      sub={isLead ? `${where} · Task ${task.number} · ${STAGE_LABEL[task.stage]}` : `${taskTitle(task)} · ${where}`}
      subs={subs}
      isTaskOrchestrator={active.kind === "orchestrator"}
    />
  );
}
