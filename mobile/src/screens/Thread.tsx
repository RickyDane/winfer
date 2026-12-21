import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import type { DesktopClient } from "../client";
import { ago, firstMessages, go, goBack, haptic, useClient, useTick } from "../hooks";
import type { BgItem, Changes, Message, ModelOption, Pane } from "../protocol";
import { forMachine } from "../multi";
import { activeIsServer } from "../pairing";
import { tooBig, uploadFiles } from "../upload";
import { Chip, Composer } from "../ui/Composer";
import { ESig, I, PMark, Spin, type IconId } from "../ui/icons";
import { Hdr, Row, Sec, Sheet } from "../ui/kit";
import { ModeSheet, ModelSheet, effortBars, modeName, modeOf } from "../ui/ModelSheet";
import { newOutgoing, nextToSend, outbox, useOutbox } from "../ui/outbox";
import { answeredLine, answerMsg, answersFor, questionView, recordAnswer } from "../ui/questions";
import { useSheets } from "../ui/sheets";
import { paneMark } from "../ui/mark";
import { parseApproval } from "../ui/threadList";
import { openTool } from "../ui/tools";
import { shortWindow, usageFor, useUsage } from "../ui/usage";
import { providerInfo, toolText } from "./common";
import { buildDisplayRows, collapseTurns, describeStep, turnLabel, useCompactTools } from "./compactTools";
import { useShowBgNotes } from "./bgNotes";
import { Markdown } from "./Markdown";
import { backendOf, effortLabel } from "../ui/models";
import { hasPanel, paneWorkspace } from "./Overview";
import { findTaskOrchestratorPane } from "./tasks";
import { VizReport } from "./Viz";
import { MediaRow } from "./Media";
import { has } from "../features";
import { FormTakeover } from "../ui/FormTakeover";
import { PlanBlock, PrChip } from "../ui/ExtraBits";
import { formAnswer, prLook, statsLine } from "../ui/extras";

type ToolState = "running" | "done" | "failed" | "stopped" | "unknown";

/** Calls still "running" in a session that is no longer active were cut off; background work outlives its turn. */
function toolState(m: Message, active: boolean): ToolState {
  if (m.state === "running") return m.background || active ? "running" : "stopped";
  return m.state ?? "unknown";
}

export const clock = (ms: number) => {
  const s = Math.max(0, Math.floor(ms / 1000));
  const m = Math.floor(s / 60);
  return m >= 60 ? `${Math.floor(m / 60)}h ${m % 60}m` : m > 0 ? `${m}m ${s % 60}s` : `${s}s`;
};
const plural = (n: number, one: string) => `${n} ${one}${n === 1 ? "" : "s"}`;
const SILENT = /^\s*\[silent\]\.?\s*$/i;

/** A collapsible transcript line (`.x`): chevron, label, a muted summary; its rows (`.xl`) below when open. */
function X({ label, p, icon, run, children, initial = false, onToggle }: { label: ReactNode; p?: ReactNode; icon?: ReactNode; run?: boolean; children?: ReactNode; initial?: boolean; onToggle?: () => void }) {
  const [open, setOpen] = useState(initial);
  const has = !!children || !!onToggle;
  return (
    <>
      <div
        className={`x${run ? " run" : ""}${open ? " open" : ""}`}
        role={has ? "button" : undefined}
        aria-expanded={has ? open : undefined}
        onClick={() => {
          if (!has) return;
          haptic(5);
          if (onToggle) onToggle();
          else setOpen(!open);
        }}
      >
        {icon ?? (has ? <I n={open ? "chev" : "right"} /> : null)}
        {label}
        {p !== undefined && <span className="p">{p}</span>}
      </div>
      {open && children && <div className="xl">{children}</div>}
    </>
  );
}

/** One tool call (`.xi`): state, tool name, its argument, time or outcome; tap for the whole argument. */
function ToolItem({ m, state }: { m: Message; state: ToolState }) {
  const [open, setOpen] = useState(false);
  const running = state === "running";
  useTick(running ? 1000 : 0);
  const text = toolText(m.tool, m.text);
  return (
    <>
      <div className="xi" role="button" onClick={() => setOpen(!open)}>
        {running ? <Spin px={13} /> : state === "done" ? <I n="check" className="okc" /> : state === "failed" ? <I n="x" className="badc" /> : state === "stopped" ? <I n="minus" /> : <I n="check" style={{ opacity: 0.4 }} />}
        <span className="k">{m.tool ?? "Tool"}</span>
        <code>{text}</code>
        <span className="r">{m.background ? "background" : running && m.ts ? clock(Date.now() - m.ts) : state === "failed" ? <span className="badc">failed</span> : ""}</span>
      </div>
      {open && <pre className="xi-body sel">{text || "No details for this call."}</pre>}
    </>
  );
}

const fileish = (s: string) => {
  const w = s.trim().split(/\s+/)[0] ?? "";
  return w.length > 28 ? `…${w.slice(-26)}` : w;
};
const toolNames = (msgs: Message[]) => [...new Set(msgs.map((m) => `${m.tool ?? "Tool"} ${fileish(toolText(m.tool, m.text))}`.trim()))].slice(0, 3).join(" · ");

/** A run of tool calls: one expandable line; while it runs, what it does now with a spinner. */
function ToolGroup({ msgs, live, thinking, sessionActive, legacyLive }: { msgs: Message[]; live: boolean; thinking: boolean; sessionActive: boolean; legacyLive: boolean }) {
  const states = msgs.map((m, i) => (m.state ? toolState(m, sessionActive) : legacyLive && i === msgs.length - 1 ? "running" : "unknown"));
  const items = msgs.map((m, i) => <ToolItem key={m.id} m={m} state={states[i]} />);
  if (live)
    return (
      <X run icon={<Spin />} label={describeStep(msgs[msgs.length - 1] ?? null, thinking)} p={plural(msgs.length, "tool call")}>
        {items}
      </X>
    );
  return (
    <X label={plural(msgs.length, "tool call")} p={toolNames(msgs)}>
      {items}
    </X>
  );
}

const EVENT_ICON: Record<NonNullable<Message["event"]>, IconId> = { finished: "check", "needs-input": "hand", error: "alert", report: "file", bg: "term", prompt: "info", info: "info" };
const NOTICE_ICON: Record<NonNullable<Message["kind"]>, IconId> = { compact: "layers", microcompact: "minus", account: "refresh", event: "info" };

function EventRow({ msg }: { msg: Message }) {
  const ev = msg.event ?? "info";
  const more = !!msg.detail && msg.detail !== msg.text;
  return (
    <X icon={<I n={EVENT_ICON[ev] ?? "info"} className={ev === "error" ? "badc" : ev === "finished" ? "okc" : undefined} />} label={msg.text} p={msg.ts ? ago(msg.ts) : undefined}>
      {more ? (
        ev === "report" ? (
          <div className="a">
            <Markdown text={msg.detail!} />
          </div>
        ) : (
          <pre className="xi-body sel">{msg.detail}</pre>
        )
      ) : undefined}
    </X>
  );
}

/** Background tasks still running: the subagents and shells of the pane, with Stop. */
/** What runs in the background (one thread's, or every thread's with `paneId` on each item), each with Stop. */
export function BgSheet({ client, paneId, items, ready, onClose }: { client: DesktopClient; paneId: string; items: (BgItem & { paneId?: string })[]; ready: boolean; onClose: () => void }) {
  useTick(1000);
  const [stopping, setStopping] = useState<Set<string>>(new Set());
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => {
    if (!items.length) onClose();
  }, [items.length, onClose]);
  const stop = async (t: BgItem & { paneId?: string }) => {
    if (stopping.has(t.id)) return;
    haptic([6, 30, 6]);
    setErr(null);
    setStopping((s) => new Set(s).add(t.id));
    try {
      await client.request({ t: "bg.stop", paneId: t.paneId ?? paneId, taskId: t.id });
    } catch (e) {
      setErr((e as Error).message);
      setStopping((s) => {
        const next = new Set(s);
        next.delete(t.id);
        return next;
      });
    }
  };
  return (
    <Sheet label="In the background" title="In the background" sub={`${items.length} running`} onClose={onClose}>
      <div className="rows scroll">
        {items.map((t) => (
          <div key={t.id} className="row">
            <I n={t.kind === "agent" ? "agent" : "term"} />
            <div className="tx">
              <div className="l mono" style={{ fontSize: 13 }}>
                {t.title}
              </div>
              <div className="d">
                {t.kind === "agent" ? `Sub-agent · ${t.label}` : "Shell"} · {clock(Date.now() - t.startedAt)}
                {t.detail ? ` · ${t.detail}` : ""}
              </div>
            </div>
            <button className="btn sm line" disabled={!ready || stopping.has(t.id)} aria-label={`Stop ${t.title}`} onClick={() => void stop(t)}>
              {stopping.has(t.id) ? <span className="spin" /> : "Stop"}
            </button>
          </div>
        ))}
      </div>
      {err && <div className="err-line">{err}</div>}
      <div style={{ height: 6 }} />
    </Sheet>
  );
}

/** The desktop's starter prompts on a fresh session. */
export const SUGGESTIONS: { icon: IconId; title: string; prompt: string }[] = [
  { icon: "search", title: "Explore this codebase", prompt: "Give me a tour of this project: structure, entry points and how it fits together." },
  { icon: "alert", title: "Find and fix a bug", prompt: "Look for a likely bug in this project and fix it, explaining what was wrong." },
  { icon: "check", title: "Write tests for recent changes", prompt: "Find the least-tested important code here and add good tests for it." },
  { icon: "pr", title: "Review the open pull requests", prompt: "Review the open pull requests of this project and tell me what needs attention." },
];

const QUICK_DONE = ["Run the tests", "Commit this", "Summarize", "Continue"];
const QUICK_Q = ["Yes", "No", "You decide", "Explain the options"];

/** `/Users/me/code/app` → `~/code/app`. */
export const homePath = (p: string) => p.replace(/^\/(Users|home)\/[^/]+/, "~");

/** "2.4 MB", "830 KB". */
export function fileSize(n: number): string {
  if (n >= 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`;
  return `${Math.max(1, Math.round(n / 1024))} KB`;
}

/** A sub-thread row of a task's thread (`.str`). */
export interface SubThread {
  id: string;
  label: string;
  /** Its logo (`paneMark`). */
  mark: string | null;
  /** Its model's display name. */
  model?: string | null;
  status: Pane["status"];
  line: ReactNode;
  ask?: boolean;
  onOpen: () => void;
}

export function SubThreads({ subs }: { subs: SubThread[] }) {
  if (!subs.length) return null;
  const work = subs.filter((s) => s.status === "working").length;
  const asks = subs.filter((s) => s.ask).length;
  const done = subs.filter((s) => s.status === "done").length;
  const marks = [...new Set(subs.map((s) => s.mark))].slice(0, 3);
  const parts: ReactNode[] = [];
  if (work) parts.push(`${work} working`);
  if (asks)
    parts.push(
      <span key="a" className="warnc">
        {asks} ask{asks === 1 ? "s" : ""}
      </span>,
    );
  if (done) parts.push(`${done} done`);
  return (
    <div className="stc">
      <div className="sth">
        <span className="stk">
          {marks.map((p) => (
            <span key={p ?? "?"}>
              <PMark p={p} px={12} />
            </span>
          ))}
        </span>
        <b>{plural(subs.length, "sub-thread")}</b>
        <span className="tn">{parts.flatMap((x, i) => (i ? [" · ", x] : [x]))}</span>
      </div>
      <div className="stb">
        {subs.map((s) => (
          <div key={s.id} className="str" role="button" onClick={() => (haptic(5), s.onOpen())}>
            <span className="sd">
              {s.status === "working" ? <Spin /> : s.ask ? <span className="dot warn" /> : s.status === "done" ? <I n="check" s="xs" className="okc" /> : s.status === "error" ? <I n="alert" s="xs" className="badc" /> : <span className="dot" />}
            </span>
            <div className="b">
              <div className="l1">
                <b>{s.label}</b>
                <span className="md">
                  <PMark p={s.mark} px={12} />
                  {s.model}
                </span>
              </div>
              <div className="l2">{s.line}</div>
            </div>
          </div>
        ))}
      </div>
    </div>
  );
}

type SheetName = "thread" | "bg" | "model" | "mode" | "attach";

export interface ThreadProps {
  client: DesktopClient;
  paneId: string;
  /** Synthetic pane (a forked task's orchestrator) when it isn't in `state.panes`. */
  paneOverride?: Pane;
  /** Header title and subtitle instead of the pane's (a task's thread). */
  title?: string;
  sub?: ReactNode;
  /** A task's other threads, shown as rows inside this one. */
  subs?: SubThread[];
  /** Explicit back destination. */
  backTo?: string;
  /** A task's orchestrator: "Stop orchestrator" instead of closing. */
  isTaskOrchestrator?: boolean;
}

export function Thread({ client, paneId, paneOverride, title, sub, subs = [], backTo, isTaskOrchestrator = false }: ThreadProps) {
  const state = useClient(client);
  const pane = paneOverride ?? state.panes.find((p) => p.id === paneId) ?? findTaskOrchestratorPane(state.panes, paneId) ?? undefined;
  const thread = state.threads[paneId];
  const link = forMachine(state, pane?.machine);
  const [draft, setDraft] = useState("");
  const [busy, setBusy] = useState<string | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [unseen, setUnseen] = useState(false);
  const [picked, setPicked] = useState<number | null>(null);
  const [own, setOwn] = useState("");
  const { sheet, open: openSheet, push: pushSheet, close: closeSheet, closeAll } = useSheets<SheetName>();
  const [confirm, setConfirm] = useState(false);
  const [files, setFiles] = useState<File[]>([]);
  const [upload, setUpload] = useState<{ sent: number; total: number } | null>(null);
  const fileInput = useRef<HTMLInputElement>(null);
  const camInput = useRef<HTMLInputElement>(null);
  const imgInput = useRef<HTMLInputElement>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const input = useRef<HTMLTextAreaElement>(null);
  const stick = useRef(true);
  const ready = link.socket === "open" && link.desktopOnline !== false;
  const machineName = pane?.machineName ?? link.welcome?.desktop ?? (activeIsServer() ? "the server" : "your computer");
  const allQueued = useOutbox();
  const queue = allQueued.filter((o) => o.paneId === paneId);

  const raw = thread?.messages ?? [];
  const thinking = raw.at(-1)?.role === "thinking";
  const showBgNotes = useShowBgNotes(state.showBgNotes);
  const unthought = (thinking ? raw.slice(0, -1) : raw).filter((m) => !(m.role === "assistant" && SILENT.test(m.text)));
  const messages = showBgNotes ? unthought : unthought.filter((m) => m.role !== "bg");
  const bgRunning = messages.some((m) => m.background && m.state === "running");

  // Live winfer sessions push updates; reads renew the lease and heal reconnects. Others are polled.
  const statusKey = pane ? `${pane.status}:${pane.updatedAt}` : "";
  useEffect(() => {
    if (!ready) return;
    let loading = false;
    const load = async () => {
      if (loading || document.visibilityState === "hidden") return;
      loading = true;
      try {
        await client.request({ t: "thread.get", paneId, limit: 200 });
      } catch {
        /* retry on the next tick */
      } finally {
        loading = false;
      }
    };
    void load();
    const every = pane?.provider === "winfer" ? 15_000 : pane?.status === "working" || bgRunning ? 1000 : 15_000;
    const t = setInterval(load, every);
    const visible = () => document.visibilityState === "visible" && void load();
    document.addEventListener("visibilitychange", visible);
    return () => {
      clearInterval(t);
      document.removeEventListener("visibilitychange", visible);
    };
  }, [client, paneId, ready, statusKey, pane?.status, pane?.provider, bgRunning]);

  // Queued messages go out once the machine answers again, oldest first.
  useEffect(() => {
    if (!ready) return;
    const next = nextToSend(allQueued, paneId);
    if (!next) return;
    outbox({ t: "sending", id: next.id });
    client.sendMessage(paneId, next.text).then(
      () => outbox({ t: "sent", id: next.id }),
      (e: Error) => outbox({ t: "failed", id: next.id, error: e.message }),
    );
  }, [ready, allQueued, paneId, client]);

  useLayoutEffect(() => {
    const el = scroller.current;
    if (!el) return;
    if (stick.current) el.scrollTo({ top: el.scrollHeight });
    else setUnseen(true);
  }, [messages.length, raw.at(-1)?.id, raw.at(-1)?.text, pane?.request, pane?.status, queue.length]);

  const req = pane?.request ?? null;
  const qv = req?.kind === "question" ? questionView(req) : null;
  // Feature `form`: the whole form, answered on the phone step by step and sent at once.
  const form = req?.kind === "question" && req.form?.questions.length && has(state, "form", pane) ? req.form : null;
  // A new question clears the last pick and anything typed for it.
  useEffect(() => {
    setPicked(null);
    setOwn("");
  }, [req?.text]);

  function pickFiles(list: FileList | null) {
    const chosen = Array.from(list ?? []);
    const big = chosen.map(tooBig).find(Boolean);
    if (big) setErr(big);
    setFiles((current) => [...current, ...chosen.filter((f) => !tooBig(f))]);
  }

  async function send(text = draft.trim()) {
    if (busy) return;
    const attached = files;
    if (!text && !attached.length) return;
    setErr(null);
    stick.current = true;
    // Unreachable: the message waits in the outbox and goes once the machine is back.
    if (!ready && !attached.length) {
      outbox({ t: "queue", item: newOutgoing(paneId, text) });
      setDraft("");
      haptic(8);
      return;
    }
    setBusy("send");
    setDraft("");
    try {
      if (attached.length) {
        setBusy("upload");
        const uploaded = await uploadFiles((m) => client.request(m), paneId, attached, (sent, total) => setUpload({ sent, total }), pane?.machineName ?? state.welcome?.desktop);
        setUpload(null);
        setBusy("send");
        if (!req) await client.sendMessage(paneId, text, uploaded);
        else await client.request({ t: "send", paneId, text, files: uploaded });
        setFiles((current) => current.filter((f) => !attached.includes(f)));
      } else if (!req) await client.sendMessage(paneId, text);
      else await client.request({ t: "send", paneId, text });
    } catch (e) {
      // Text alone stays in the thread as "Not sent" with Retry; with files the draft comes back.
      if (attached.length) {
        setDraft((d) => d || text);
        setErr((e as Error).message);
      } else {
        const item = newOutgoing(paneId, text);
        outbox({ t: "queue", item });
        outbox({ t: "sending", id: item.id });
        outbox({ t: "failed", id: item.id, error: (e as Error).message });
      }
    } finally {
      setUpload(null);
      setBusy(null);
    }
  }

  async function act(kind: "approve" | "decline" | "interrupt") {
    if (busy) return;
    setBusy(kind);
    setErr(null);
    haptic(kind === "interrupt" ? [6, 30, 6] : 8);
    stick.current = true;
    try {
      await client.request({ t: kind, paneId });
    } catch (e) {
      setErr((e as Error).message);
    } finally {
      setBusy(null);
    }
  }

  async function chooseOption(n: number, label: string) {
    if (busy) return;
    setBusy("choose");
    setErr(null);
    haptic([8, 30, 8]);
    try {
      await client.request({ t: "choose", paneId, option: n });
      recordAnswer(paneId, label, messages.length);
      stick.current = true;
    } catch (e) {
      setErr((e as Error).message);
    } finally {
      setBusy(null);
    }
  }

  async function answer() {
    if (!qv || busy) return;
    const msg = answerMsg(paneId, qv, picked, own);
    if (!msg) return;
    const label = own.trim() || qv.options.find((o) => o.n === picked)?.label || "";
    setBusy("choose");
    setErr(null);
    haptic([8, 30, 8]);
    try {
      await client.request(msg);
      recordAnswer(paneId, label, messages.length);
      setOwn("");
      setPicked(null);
      stick.current = true;
    } catch (e) {
      setErr((e as Error).message);
    } finally {
      setBusy(null);
    }
  }

  async function submitForm(list: string[]) {
    if (!form || busy) return;
    setBusy("choose");
    setErr(null);
    try {
      const r = await client.request(formAnswer(paneId, form, list));
      if (r.t === "ack" && !r.ok) throw new Error(r.error || "The machine didn't take the answers");
      list.forEach((a) => recordAnswer(paneId, a.trim() || "Skipped", messages.length));
      stick.current = true;
    } catch (e) {
      setErr((e as Error).message);
    } finally {
      setBusy(null);
    }
  }

  const working = pane?.status === "working";
  const active = working || pane?.status === "needs-input";
  const compactTools = useCompactTools(state.compactTools);
  const built = buildDisplayRows(messages, working, thinking, compactTools);
  const [expandedTurns, setExpandedTurns] = useState<ReadonlySet<string>>(() => new Set());
  const rows = collapseTurns(built.rows, active, expandedTurns);
  const background = pane?.background ?? [];
  const current = working ? ([...messages].reverse().find((m) => m.role === "tool" && !m.background && m.state === "running") ?? null) : null;
  const cfg = pane?.config ?? null;
  const plan = pane?.plan?.length && has(state, "plan", pane) ? pane.plan : null;
  const prShown = !!pane?.pr && has(state, "pr", pane);
  const changesOk = !!pane && !pane.home && has(state, "changes", pane);
  // The thread sheet's "Changes" row: its totals, read when the sheet opens.
  const [changes, setChanges] = useState<Changes | null>(null);
  useEffect(() => {
    if (sheet !== "thread" || !changesOk || !pane) return;
    let live = true;
    client
      .request({ t: "changes.get", paneId: pane.id })
      .then((r) => live && r.t === "changes" && setChanges(r))
      .catch(() => {});
    return () => void (live = false);
  }, [sheet, changesOk, pane?.id, client]);
  const backend = cfg ? backendOf(cfg.model) : null;
  const info = providerInfo(pane?.provider ?? null);
  const mark = pane ? paneMark(pane) : null;
  const first = messages.length === 0 && !pane?.reply ? (firstMessages.get(paneId) ?? null) : null;
  useEffect(() => {
    if (messages.length > 0) firstMessages.delete(paneId);
  }, [paneId, messages.length]);
  const empty = !!thread && messages.length === 0 && !pane?.reply && !first && !queue.length;
  const answered = answersFor(paneId);
  const answeredAt = answered.length && !req ? answered[answered.length - 1].at : -1;
  const lastUser = [...messages].reverse().find((m) => m.role === "user");
  useTick(working ? 1000 : 0);

  const back = () => (backTo ? go(backTo) : goBack("/"));
  const ws = pane ? paneWorkspace(state, pane) : undefined;
  const panel = !!pane && hasPanel(state, pane);
  const ownTerminal = !!pane && pane.provider !== "winfer" && !pane.home;

  const closeSession = () => {
    if (!pane) return;
    if (pane.status === "working" && !confirm) return setConfirm(true);
    haptic([10, 30, 10]);
    closeAll();
    void client.request({ t: "pane.close", paneId: pane.id }).catch(() => {});
    if (!isTaskOrchestrator) back();
  };

  // Model + effort sheet: a winfer code chat's models, by backend.
  const [models, setModels] = useState<ModelOption[] | null>(null);
  const [railTab, setRailTab] = useState<string | null>(null);
  const { providers: usage } = useUsage(client);
  useEffect(() => {
    if (sheet !== "model" || !pane || models) return;
    client
      .request({ t: "config.get", paneId: pane.id })
      .then((r) => setModels(r.t === "config" ? r.models : []))
      .catch(() => setModels([]));
  }, [sheet, pane, models, client]);
  const backendIds = [...new Set((models ?? []).map((m) => (m.id.includes("/") ? m.id.split("/")[0] : "")).filter(Boolean))];
  const tab = railTab ?? backend?.id ?? backendIds[0] ?? null;
  const setModel = async (change: { model?: string; effort?: string; mode?: string; ultracode?: boolean }) => {
    if (!pane || busy) return;
    setBusy("set");
    setErr(null);
    try {
      const r = await client.request({ t: "pane.set", paneId: pane.id, ...change });
      if (r.t === "ack" && !r.ok) throw new Error(r.error || "The machine didn't change it");
    } catch (e) {
      setErr((e as Error).message);
    } finally {
      setBusy(null);
    }
  };
  const win = shortWindow(usageFor(usage, backend?.id ?? pane?.provider ?? null));

  const mode = cfg ? modeOf(cfg.mode, cfg.yolo) : null;
  const tools = (
    <>
      <Chip ic label="Attach" disabled={!pane} onClick={() => openSheet("attach")}>
        <I n="plus" s="s" />
      </Chip>
      {mode && (
        <Chip ic label={`Mode: ${modeName(cfg?.mode) || mode.label}`} onClick={() => openSheet("mode")}>
          <I n={mode.id} s="s" />
        </Chip>
      )}
      {cfg ? (
        <Chip label="Model and effort" disabled={!ready} onClick={() => openSheet("model")}>
          <PMark p={mark} px={16} />
          <span className="ell" style={{ maxWidth: 120 }}>
            {cfg.label || "Model"}
          </span>
          {cfg.efforts.length > 1 && <span className="eff">· {effortLabel(cfg.effort)}</span>}
        </Chip>
      ) : (
        pane && (
          <span className="chip" style={{ cursor: "default" }}>
            <PMark p={mark} px={16} />
            {info?.name}
          </span>
        )
      )}
    </>
  );

  const att =
    files.length || upload ? (
      <div className="att">
        {files.map((f, i) => (
          <span key={`${f.name}-${i}`} title={f.name}>
            {f.type.startsWith("image/") ? <i /> : <I n="file" s="xs" />}
            <span className="ell" style={{ maxWidth: 140 }}>
              {f.name}
            </span>
            <small style={{ color: "var(--subtle)" }}>{fileSize(f.size)}</small>
            {!busy && (
              <button aria-label={`Remove ${f.name}`} onClick={() => setFiles((c) => c.filter((_, j) => j !== i))}>
                <I n="x" />
              </button>
            )}
          </span>
        ))}
        {upload && <span>Sending files… {upload.total ? Math.round((upload.sent / upload.total) * 100) : 0}%</span>}
      </div>
    ) : null;

  const quick = !draft && !req && pane?.status === "done" ? QUICK_DONE : !draft && qv && !qv.options.length ? QUICK_Q : null;
  const hasContent = !!draft.trim() || files.length > 0;
  const sendMode = working && !hasContent ? "stop" : hasContent ? "send" : "off";
  const placeholder = qv ? "Type your answer…" : working ? "Steer the thread…" : "Message the thread…";

  const subtitle =
    sub ??
    (pane ? (
      <>
        {[pane.machineName, pane.home ? "Home" : pane.workspace].filter(Boolean).join(" · ")}
        {cfg?.branch && (
          <>
            {" · "}
            <I n="branch" />
            {cfg.branch}
          </>
        )}
      </>
    ) : state.panes.length ? (
      "This thread was closed"
    ) : (
      "Loading…"
    ));

  // ---- transcript ----
  const feed: ReactNode[] = [];
  const answeredRow = () => {
    const a = answeredLine(answered);
    return (
      a && (
        <div key="answered" className="qdone">
          <I n="check" />
          {a.title}
          <span className="p">{a.detail}</span>
        </div>
      )
    );
  };
  let msgCount = 0;
  let answeredShown = false;
  rows.forEach((b, i) => {
    if (b.kind === "turn") {
      const open = expandedTurns.has(b.key);
      const label = turnLabel(b.ms, b.steps);
      const [lead, steps] = label.split(" · ");
      feed.push(
        <X
          key={b.key}
          label={lead}
          p={steps}
          icon={<I n={open ? "chev" : "right"} />}
          onToggle={() => {
            const next = new Set(expandedTurns);
            if (!next.delete(b.key)) next.add(b.key);
            setExpandedTurns(next);
          }}
        />,
      );
      return;
    }
    if (b.kind === "work-group" || b.kind === "tools") {
      feed.push(<ToolGroup key={b.key} msgs={b.msgs} live={b.kind === "work-group" && b.active} thinking={b.kind === "work-group" && b.thinking} sessionActive={active} legacyLive={working && i === rows.length - 1} />);
      msgCount += b.msgs.length;
      return;
    }
    const m = b.msg;
    msgCount++;
    if (m.report)
      feed.push(
        <div key={m.id} className="viz-wrap">
          <VizReport report={m.report} />
        </div>,
      );
    else if (m.media)
      feed.push(
        <div key={m.id} className="viz-wrap">
          <MediaRow client={client} paneId={paneId} msg={m} media={m.media} />
        </div>,
      );
    else if (m.role === "bg")
      feed.push(
        <X key={m.id} icon={<I n="term" />} label={m.text} p={m.state === "failed" ? "failed" : undefined}>
          {m.detail ? <pre className="xi-body sel">{m.detail}</pre> : undefined}
        </X>,
      );
    else if (m.role === "notice" && m.kind === "event") feed.push(<EventRow key={m.id} msg={m} />);
    else if (m.role === "notice")
      feed.push(
        <div key={m.id} className="notice">
          <I n={NOTICE_ICON[m.kind ?? "compact"] ?? "info"} />
          {m.text}
        </div>,
      );
    else if (m.role === "user")
      feed.push(
        <div key={m.id} className="u sel">
          {m.text}
        </div>,
      );
    else
      feed.push(
        <div key={m.id} className="a sel">
          {thread?.source === "screen" ? <pre className="screen-text">{m.text}</pre> : <Markdown text={m.text} />}
        </div>,
      );
    if (answeredAt >= 0 && !answeredShown && msgCount >= answeredAt) {
      answeredShown = true;
      feed.push(answeredRow());
    }
  });
  if (answeredAt >= 0 && !answeredShown) feed.push(answeredRow());

  const errorOut = !!pane && !working && pane.status === "error";
  const body = (
    <div className="feed">
      {!thread && ready && !first && (
        <div className="load">
          <span className="spin" /> Loading the thread…
        </div>
      )}
      {first && <div className="u">{first}</div>}
      {first && (
        <X label="Setup" initial icon={<I n="chev" />}>
          <div className="xi">
            <I n="check" className="okc" />
            <span className="k">Project</span>
            <code>{pane?.workspace ?? ""}</code>
          </div>
          <div className="xi">
            {pane?.status === "working" ? <I n="check" className="okc" /> : <Spin px={13} />}
            <span className="k">Start</span>
            <code>{[info?.name, cfg?.label].filter(Boolean).join(" · ") || "the agent"}</code>
          </div>
        </X>
      )}
      {thread && messages.length === 0 && pane?.reply && (
        <div className="a">
          <Markdown text={pane.reply} />
        </div>
      )}
      {empty && (
        <div>
          <div style={{ fontSize: 22, fontWeight: 600, letterSpacing: "-.01em" }}>What should we build?</div>
          <div style={{ fontSize: 13.5, color: "var(--subtle)", marginTop: 4 }}>{[cfg?.label || info?.name, modeName(cfg?.mode), cfg?.cwd ? homePath(cfg.cwd) : pane?.workspace].filter(Boolean).join(" · ")}</div>
          {!req && (
            <div className="rows" style={{ margin: "8px -18px 0" }}>
              {SUGGESTIONS.map((s) => (
                <Row key={s.title} i={s.icon} l={s.title} chev={false} disabled={!ready || !!busy} onClick={() => void send(s.prompt)} />
              ))}
            </div>
          )}
        </div>
      )}
      {feed}
      {plan && <PlanBlock plan={plan} />}
      {subs.length > 0 && <SubThreads subs={subs} />}
      {queue.map((o) => (
        <div key={o.id} style={{ display: "contents" }}>
          <div className={`u${o.state === "failed" ? " fail" : ""}`} style={o.state === "queued" ? { opacity: 0.8 } : undefined}>
            {o.text}
          </div>
          {o.state === "failed" ? (
            <div className="ufail">
              <I n="alert" s="xs" />
              Not sent · {o.error ?? `${machineName} didn't answer`} ·
              <button style={{ fontWeight: 500, textDecoration: "underline", color: "inherit", fontSize: 12 }} onClick={() => (haptic(6), outbox({ t: "retry", id: o.id }))}>
                Retry
              </button>
            </div>
          ) : (
            <div className="uq">
              <I n="clock" s="xs" />
              {o.state === "sending" ? "Sending…" : `Queued · sends when ${machineName} is back`}
            </div>
          )}
        </div>
      ))}
      {req?.kind === "approval" && (
        <div className="qwait">
          <i />
          Waiting for approval
        </div>
      )}
      {form && form.offset + form.questions.length > 1 && (
        <div className="qwait">
          <i />
          Waiting for your answers…
          {form.offset > 0 && (
            <span style={{ color: "var(--subtle)", fontSize: 12.5 }}>
              {form.offset} of {form.offset + form.questions.length} answered
            </span>
          )}
        </div>
      )}
      {qv && !(form && form.offset + form.questions.length > 1) && (
        <div className="qwait">
          <i />
          Waiting for your answer{qv.total ? "s" : ""}…
          {qv.total && qv.step ? (
            <span style={{ color: "var(--subtle)", fontSize: 12.5 }}>
              {qv.step - 1} of {qv.total} answered
            </span>
          ) : null}
        </div>
      )}
      {pane && working && !built.hasLiveGroup && (
        <div className="x run">
          <Spin />
          {thinking ? (
            "Thinking…"
          ) : current ? (
            <>
              {current.tool ?? "Working"} <code>{fileish(toolText(current.tool, current.text))}</code>
            </>
          ) : (
            pane.message || "Working…"
          )}
        </div>
      )}
      {errorOut && (
        <div className="errb">
          <div className="h">
            <I n="alert" s="s" />
            Stopped{pane.message ? `: ${pane.message.split("\n")[0]}` : " with an error"}
          </div>
          {pane.message?.includes("\n") && <pre className="sel">{pane.message.split("\n").slice(1).join("\n")}</pre>}
          <div className="acts">
            {lastUser && (
              <button className="btn sm line" disabled={!ready || !!busy} onClick={() => void send(lastUser.text)}>
                <I n="refresh" s="s" />
                Retry
              </button>
            )}
            {panel && ws && (
              <button className="btn sm ghost" onClick={() => openTool(ws.id, "terminal", ownTerminal ? pane.id : undefined)}>
                <I n="term" s="s" />
                Open terminal
              </button>
            )}
          </div>
        </div>
      )}
    </div>
  );

  // ---- composer, or the approval / question that takes its place ----
  let dock: ReactNode;
  if (req?.kind === "approval") {
    const a = parseApproval(req.text);
    const extra = (req.options ?? []).filter((o) => o.n !== 1 && !/^no\b/i.test(o.label));
    dock = (
      <div className="cwrap">
        {err && <div className="err-line">{err}</div>}
        <div className="take q">
          <div className="tk-h">
            <PMark p={mark} px={16} />
            <b>{info?.name ?? "The agent"} wants to run</b>
            <span className="sp" />
            {a.tool && <span>{a.tool}</span>}
          </div>
          <div className="tk-code sel">{a.command}</div>
          {a.note && <div className="tk-d">{a.note}</div>}
          {extra.slice(1).map((o) => (
            <button key={o.n} className="qo" disabled={!ready || !!busy} onClick={() => void chooseOption(o.n, o.label)}>
              <span className="k">{o.n}</span>
              <div className="tx">{o.label}</div>
            </button>
          ))}
          <div className="tk-f">
            <button className="btn sm line" style={{ flex: 1 }} disabled={!ready || !!busy} onClick={() => void act("decline")}>
              Deny
            </button>
            {extra[0] && (
              <button className="btn sm line" style={{ flex: 1.3, minWidth: 0 }} disabled={!ready || !!busy} onClick={() => void chooseOption(extra[0].n, extra[0].label)}>
                <span className="ell">{/^yes,? and don.t ask/i.test(extra[0].label) ? "Always allow" : extra[0].label}</span>
              </button>
            )}
            <button className="btn sm pri" style={{ flex: 1 }} disabled={!ready || !!busy} onClick={() => void act("approve")}>
              {busy === "approve" ? <span className="spin" /> : "Allow"}
            </button>
          </div>
        </div>
      </div>
    );
  } else if (form) {
    dock = (
      <FormTakeover
        key={`${form.id}:${form.offset}`}
        form={form}
        who={`${info?.name ?? "The agent"} asks`}
        provider={backend?.id ?? pane?.provider}
        ready={ready}
        busy={busy === "choose"}
        err={err}
        onSubmit={(a) => void submitForm(a)}
      />
    );
  } else if (qv && qv.options.length) {
    const can = !!own.trim() || picked !== null;
    const last = !(qv.step && qv.total && qv.step < qv.total);
    dock = (
      <div className="cwrap">
        {err && <div className="err-line">{err}</div>}
        <div className="take q">
          <div className="tk-h">
            <PMark p={mark} px={16} />
            <b>{qv.name ?? `${info?.name ?? "The agent"} asks`}</b>
            <span className="sp" />
            {qv.step && qv.total ? (
              <>
                <span className="tnum">
                  {qv.step} of {qv.total}
                </span>
                <span className="qprog">
                  {Array.from({ length: qv.total }, (_, k) => (
                    <i key={k} className={k < qv.step! - 1 ? "f" : k === qv.step! - 1 ? "c" : ""} />
                  ))}
                </span>
              </>
            ) : null}
          </div>
          <div className="tk-q sel">{qv.body}</div>
          <div className="tk-opts">
            {qv.options.map((o, k) => (
              <button key={o.n} className={`qo${picked === o.n ? " sel" : ""}`} disabled={!ready || !!busy} onClick={() => (haptic(5), setPicked(o.n), setOwn(""))}>
                <span className="k">{k + 1}</span>
                <div className="tx">
                  {o.label}
                  {o.detail && <small>{o.detail}</small>}
                </div>
                <I n="check" s="s" className="ck" />
              </button>
            ))}
            <label className="qo own">
              <span className="k">{qv.options.length + 1}</span>
              <input
                value={own}
                onChange={(e) => {
                  setOwn(e.target.value);
                  if (e.target.value) setPicked(null);
                }}
                placeholder="Your own answer…"
                enterKeyHint="send"
                onKeyDown={(e) => e.key === "Enter" && void answer()}
              />
            </label>
          </div>
          <div className="tk-f">
            <span className="sp" />
            <button className="btn sm pri" style={{ minWidth: 84 }} disabled={!ready || !!busy || !can} onClick={() => void answer()}>
              {busy === "choose" ? <span className="spin" /> : last ? "Submit" : "Next"}
            </button>
          </div>
        </div>
      </div>
    );
  } else
    dock = (
      <Composer
        inputRef={input}
        value={draft}
        onChange={setDraft}
        onSend={() => void send()}
        onStop={() => void act("interrupt")}
        send={sendMode}
        disabled={!!busy || (!ready && files.length > 0)}
        placeholder={placeholder}
        tools={tools}
        att={att}
        err={err}
        above={
          quick && ready ? (
            <div className="quick">
              {quick.map((q) => (
                <button key={q} onClick={() => (haptic(5), setDraft(q), input.current?.focus())}>
                  {q}
                </button>
              ))}
            </div>
          ) : undefined
        }
      />
    );

  const turnStats = pane?.stats && has(state, "stats", pane) ? statsLine(pane.stats) : null;
  const statsLeft = turnStats ? turnStats : working && lastUser?.ts ? `${clock(Date.now() - lastUser.ts)}${cfg?.label ? ` · ${cfg.label}` : ""}` : null;

  return (
    <>
      <Hdr
        onBack={back}
        t={title ?? pane?.title ?? "Thread"}
        s={subtitle}
        r={
          pane && (
            <>
              {pane.pr && has(state, "pr", pane) && (
                <button className="ib" style={{ width: "auto", padding: "0 6px" }} aria-label={`Pull request #${pane.pr.number}`} onClick={() => (haptic(5), setConfirm(false), openSheet("thread"))}>
                  <PrChip pr={pane.pr} />
                </button>
              )}
              <button className="ib" aria-label="More" onClick={() => (haptic(5), setConfirm(false), openSheet("thread"))}>
                <I n="more" />
              </button>
            </>
          )
        }
      />
      <div
        className="scroll"
        data-bottom
        ref={scroller}
        onScroll={(e) => {
          const el = e.currentTarget;
          stick.current = el.scrollHeight - el.scrollTop - el.clientHeight < 80;
          if (stick.current) setUnseen(false);
        }}
      >
        {body}
      </div>
      <div style={{ position: "relative", flex: "none" }}>
        {unseen && (
          <button
            className="jump"
            aria-label="Jump to latest"
            onClick={() => {
              stick.current = true;
              setUnseen(false);
              scroller.current?.scrollTo({ top: scroller.current.scrollHeight, behavior: "smooth" });
            }}
          >
            <I n="down" s="s" />
          </button>
        )}
      </div>
      {(statsLeft || background.length > 0) && !req && (
        <div className="stats">
          <span>{statsLeft}</span>
          <span className="sp" />
          {background.length > 0 && (
            <button onClick={() => (haptic(5), openSheet("bg"))} style={{ font: "inherit", color: "inherit", display: "flex", alignItems: "center", gap: 4 }}>
              <I n="term" s="xs" /> {background.length} running
            </button>
          )}
        </div>
      )}
      {dock}
      <input ref={fileInput} type="file" multiple hidden onChange={(e) => (pickFiles(e.target.files), (e.target.value = ""))} />
      <input ref={imgInput} type="file" accept="image/*" multiple hidden onChange={(e) => (pickFiles(e.target.files), (e.target.value = ""))} />
      <input ref={camInput} type="file" accept="image/*" capture="environment" hidden onChange={(e) => (pickFiles(e.target.files), (e.target.value = ""))} />

      {sheet === "attach" && (
        <Sheet label="Attach" title="Attach" onClose={closeSheet}>
          <div className="rows">
            <Row i="camera" l="Take photo" chev={false} onClick={() => (closeSheet(), camInput.current?.click())} />
            <Row i="image" l="Photo library" chev={false} onClick={() => (closeSheet(), imgInput.current?.click())} />
            <Row i="file" l="Files" chev={false} onClick={() => (closeSheet(), fileInput.current?.click())} />
            <Row
              i="paste"
              l="Paste from clipboard"
              chev={false}
              onClick={() => {
                closeSheet();
                void navigator.clipboard
                  ?.readText()
                  .then((t) => t && setDraft((d) => (d ? `${d}\n${t}` : t)))
                  .catch(() => setErr("The clipboard can't be read here. Long-press the message field and paste."));
              }}
            />
          </div>
          <div style={{ height: 6 }} />
        </Sheet>
      )}
      {sheet === "mode" && (
        <ModeSheet
          mode={cfg?.mode}
          yolo={cfg?.yolo}
          modes={has(state, "mode", pane) ? cfg?.modes : null}
          current={cfg?.modeId}
          onPick={(mode) => void setModel({ mode }).then(closeSheet)}
          busy={!ready || busy === "set"}
          err={err}
          onClose={closeSheet}
        />
      )}
      {sheet === "model" && cfg && (
        <ModelSheet
          rail={backendIds.map((b) => ({ id: b, provider: b, label: backendOf(`${b}/x`)?.name ?? b }))}
          tab={tab}
          onTab={setRailTab}
          models={models === null ? null : backendIds.length > 1 && tab ? models.filter((m) => m.id.startsWith(`${tab}/`)) : models}
          selected={cfg.model}
          onSelect={(id) => {
            if (id && id !== cfg.model) void setModel({ model: id });
          }}
          efforts={cfg.efforts}
          effort={cfg.effort}
          onEffort={(e) => {
            if (e !== cfg.effort) void setModel({ effort: e });
          }}
          account={win ? { n: 1, left: `${Math.round(win.left)}% left` } : null}
          ultracode={has(state, "ultracode", pane) && cfg.ultracodeOk ? { on: !!cfg.ultracode, onChange: (on) => void setModel({ ultracode: on }) } : null}
          busy={!ready || busy === "set"}
          err={err}
          onClose={closeSheet}
        />
      )}
      {sheet === "bg" && pane && <BgSheet client={client} paneId={pane.id} items={background} ready={ready} onClose={closeSheet} />}
      {sheet === "thread" && pane && (
        <Sheet
          label="Thread"
          onClose={closeSheet}
          head={
            <div className="shh">
              <div style={{ flex: 1, minWidth: 0 }}>
                <b style={{ display: "block" }} className="ell">
                  {title ?? pane.title}
                </b>
                <small>{[pane.home ? "Home" : pane.workspace, cfg?.label ?? info?.name, cfg && cfg.efforts.length > 1 ? effortLabel(cfg.effort) : null, modeName(cfg?.mode)].filter(Boolean).join(" · ")}</small>
              </div>
              <button className="ib" aria-label="Close" onClick={closeSheet}>
                <I n="x" />
              </button>
            </div>
          }
        >
          <div className="scroll">
            {cfg && (
              <div className="rows">
                <Row icon={<PMark p={mark} />} l="Model" v={cfg.label} onClick={() => pushSheet("model")} />
                {cfg.efforts.length > 1 && (
                  <Row
                    icon={
                      <span style={{ width: 18, display: "grid", placeItems: "center" }}>
                        <ESig n={effortBars(cfg.effort)} />
                      </span>
                    }
                    l="Effort"
                    v={effortLabel(cfg.effort)}
                    onClick={() => pushSheet("model")}
                  />
                )}
              </div>
            )}
            {(changesOk || prShown) && (
              <div className="rows" style={cfg ? { marginTop: 10 } : undefined}>
                {changesOk && (
                  <Row
                    i="diff"
                    l="Changes"
                    v={
                      changes ? (
                        changes.files.length ? (
                          <>
                            <span className="add">+{changes.add}</span> <span className="del">−{changes.del}</span>
                          </>
                        ) : (
                          "None"
                        )
                      ) : undefined
                    }
                    onClick={() => (closeAll(), go(`/changes/${encodeURIComponent(pane.id)}`))}
                  />
                )}
                {prShown && pane.pr && (
                  <Row
                    i={pane.pr.state === "merged" ? "merge" : pane.pr.state === "draft" ? "prd" : "pr"}
                    l={`Pull request #${pane.pr.number}`}
                    v={<span className={prLook(pane.pr).tone}>{prLook(pane.pr).word}</span>}
                    onClick={() => window.open(pane.pr!.url, "_blank", "noopener")}
                  />
                )}
              </div>
            )}
            {panel && ws && (
              <>
                <Sec t="Tools" />
                <div className="rows">
                  <Row i="globe" l="Browser" disabled={!ready} onClick={() => (closeAll(), openTool(ws.id, "browser"))} />
                  <Row i="term" l="Terminal" v={ownTerminal ? "This agent" : undefined} disabled={!ready} onClick={() => (closeAll(), openTool(ws.id, "terminal", ownTerminal ? pane.id : undefined))} />
                  <Row i="folder" l="Files" disabled={!ready} onClick={() => (closeAll(), openTool(ws.id, "files"))} />
                  <Row i="smartphone" l="Devices" disabled={!ready} onClick={() => (closeAll(), openTool(ws.id, "devices"))} />
                  {background.length > 0 && <Row i="activity" l="In the background" v={`${background.length} running`} onClick={() => pushSheet("bg")} />}
                </div>
              </>
            )}
            {!panel && background.length > 0 && (
              <div className="rows">
                <Row i="activity" l="In the background" v={`${background.length} running`} onClick={() => pushSheet("bg")} />
              </div>
            )}
            <div className="rows" style={{ marginTop: 10 }}>
              <Row
                i="copy"
                l="Copy link to thread"
                chev={false}
                onClick={() => {
                  void navigator.clipboard?.writeText(`${location.origin}${location.pathname}#/pane/${encodeURIComponent(pane.id)}`).catch(() => {});
                  closeSheet();
                }}
              />
              {!pane.home && !isTaskOrchestrator && (
                <Row
                  i="archive"
                  l={pane.archived ? "Restore from archive" : "Archive"}
                  chev={false}
                  disabled={!ready}
                  onClick={() => {
                    closeAll();
                    void client.request({ t: "pane.archive", paneId: pane.id, restore: !!pane.archived }).catch(() => {});
                  }}
                />
              )}
              {working && <Row i="stop" l={isTaskOrchestrator ? "Stop orchestrator" : "Stop agent"} cls="dang" chev={false} disabled={!ready} onClick={() => (closeAll(), void act("interrupt"))} />}
              <Row i="x" l={isTaskOrchestrator ? (confirm ? "Stop the orchestrator now?" : "Close orchestrator") : confirm ? "Stop the agent and close?" : "Close thread"} cls="dang" chev={false} disabled={!ready} onClick={closeSession} />
            </div>
            <div style={{ height: 6 }} />
          </div>
        </Sheet>
      )}
    </>
  );
}
