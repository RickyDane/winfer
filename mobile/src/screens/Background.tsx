// What runs in the background (subagents, shells, watchers): the grouped list, each with its
// output and Stop, the sheet around it and the chip above a thread's composer.
import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { DesktopClient } from "../client";
import { haptic, useTick } from "../hooks";
import type { BgItem } from "../protocol";
import { I } from "../ui/icons";
import { Sec, Sheet } from "../ui/kit";
import { clock } from "../ui/transcripts";

export type BgTask = BgItem & { paneId?: string };
type Kind = "agent" | "shell" | "watch";

/** The desktop labels a watcher (it outlives its thread) "persistent". */
const kindOf = (t: BgItem): Kind => (t.kind === "agent" ? "agent" : t.label === "persistent" ? "watch" : "shell");

const KINDS: [Kind, string, string][] = [
  ["agent", "Agents", "agent"],
  ["shell", "Shells", "shell"],
  ["watch", "Watchers", "watcher"],
];

const ICONS = { agent: "agent", shell: "term", watch: "eye" } as const;

/** "2 agents", "1 shell", … for the kinds that run. */
function counts(items: BgItem[]) {
  return KINDS.flatMap(([kind, , word]) => {
    const n = items.filter((t) => kindOf(t) === kind).length;
    return n ? [{ kind, n, text: `${n} ${word}${n === 1 ? "" : "s"}` }] : [];
  });
}

const Live = ({ kind }: { kind: Kind }) => (kind === "agent" ? <span className="spin accc" /> : <span className={`bg-dot${kind === "watch" ? " warn" : ""}`} />);

/** The end of a task's output, asked for again while it is open. */
function Output({ client, paneId, task, ready }: { client: DesktopClient; paneId: string; task: BgTask; ready: boolean }) {
  const [tail, setTail] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const box = useRef<HTMLPreElement>(null);
  const atEnd = useRef(true);
  useEffect(() => {
    if (!ready) return;
    let live = true;
    let timer: ReturnType<typeof setTimeout>;
    const load = async () => {
      try {
        const r = await client.request({ t: "bg.tail", paneId, taskId: task.id });
        if (live && r.t === "ack" && r.ok) setTail(r.tail ?? "");
      } catch {
        // An older desktop, or the task just ended: what the row already knows stands in.
        if (live) setTail((v) => v ?? "");
      }
      if (live) timer = setTimeout(load, 2000);
    };
    void load();
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [client, paneId, task.id, ready]);
  const text = tail || task.detail || "";
  useLayoutEffect(() => {
    if (atEnd.current && box.current) box.current.scrollTop = box.current.scrollHeight;
  }, [text]);
  return (
    <>
      <pre
        ref={box}
        className="bg-out"
        onScroll={(e) => {
          const el = e.currentTarget;
          atEnd.current = el.scrollHeight - el.scrollTop - el.clientHeight < 12;
        }}
      >
        {text || (tail === null && ready ? "Loading…" : "No output yet.")}
      </pre>
      {text && (
        <button
          className="btn sm line"
          onClick={() =>
            void navigator.clipboard?.writeText(text).then(() => {
              setCopied(true);
              setTimeout(() => setCopied(false), 1500);
            })
          }
        >
          <I n={copied ? "check" : "copy"} s="s" /> {copied ? "Copied" : "Copy"}
        </button>
      )}
    </>
  );
}

function BgRow({ client, paneId, task, ready, onThread }: { client: DesktopClient; paneId: string; task: BgTask; ready: boolean; onThread?: () => void }) {
  const [open, setOpen] = useState(false);
  const [stopping, setStopping] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const kind = kindOf(task);
  const chips = kind === "agent" ? task.label.split(" · ") : kind === "watch" ? ["keeps running after the thread"] : [];
  const stop = async () => {
    if (stopping) return;
    haptic([6, 30, 6]);
    setErr(null);
    setStopping(true);
    try {
      await client.request({ t: "bg.stop", paneId, taskId: task.id });
    } catch (e) {
      setErr((e as Error).message);
      setStopping(false);
    }
  };
  return (
    <div className={`bg-it${open ? " open" : ""}`}>
      <div className="bg-hd">
        <button className="bg-tap" aria-expanded={open} onClick={() => (haptic(5), setOpen(!open))}>
          <span className="bg-st">
            <Live kind={kind} />
          </span>
          <span className="bg-tx">
            <span className="bg-t">
              <b className={kind === "shell" ? "mono" : ""}>{task.title}</b>
              <time>{clock(Date.now() - task.startedAt)}</time>
            </span>
            {chips.length > 0 && (
              <span className="bg-chips">
                {chips.map((c) => (
                  <span key={c}>{c}</span>
                ))}
              </span>
            )}
            {!open && task.detail && <span className="bg-now">{task.detail}</span>}
          </span>
        </button>
        {!open && (
          <button className={`bg-stop${stopping ? " busy" : ""}`} disabled={!ready || stopping} aria-label={`Stop ${task.title}`} onClick={() => void stop()}>
            <i />
          </button>
        )}
      </div>
      {open && (
        <div className="bg-more">
          <Output client={client} paneId={paneId} task={task} ready={ready} />
          <div className="bg-acts">
            {onThread && (
              <button className="btn sm line" onClick={onThread}>
                <I n="msg" s="s" /> Open thread
              </button>
            )}
            <button className="btn sm bg-end" disabled={!ready || stopping} aria-label={`Stop ${task.title}`} onClick={() => void stop()}>
              {stopping ? <span className="spin" /> : "Stop"}
            </button>
          </div>
        </div>
      )}
      {err && <div className="err-line">{err}</div>}
    </div>
  );
}

/** Rows for `items`; `paneId` is theirs unless an item names its own. */
export function BgRows({ client, paneId, items, ready, onThread }: { client: DesktopClient; paneId: string; items: BgTask[]; ready: boolean; onThread?: () => void }) {
  useTick(1000);
  return (
    <div className="bg-list">
      {items.map((t) => (
        <BgRow key={`${t.paneId ?? paneId}:${t.id}`} client={client} paneId={t.paneId ?? paneId} task={t} ready={ready} onThread={onThread} />
      ))}
    </div>
  );
}

/** One thread's background work, grouped by kind. */
export function BgSheet({ client, paneId, items, ready, onClose }: { client: DesktopClient; paneId: string; items: BgTask[]; ready: boolean; onClose: () => void }) {
  useEffect(() => {
    if (!items.length) onClose();
  }, [items.length, onClose]);
  return (
    <Sheet
      label="In the background"
      title={
        <>
          In the background
          <small className="bg-sub">{counts(items).map((c) => c.text).join(" · ")}</small>
        </>
      }
      onClose={onClose}
    >
      {/* The rows' wrapper stays the scroller, so a row keeps its state while others come and go. */}
      <div className="scroll">
        {KINDS.map(([kind, label]) => {
          const mine = items.filter((t) => kindOf(t) === kind);
          if (!mine.length) return null;
          return (
            <section key={kind}>
              <Sec t={label} />
              <BgRows client={client} paneId={paneId} items={mine} ready={ready} />
            </section>
          );
        })}
      </div>
      <div style={{ height: 6 }} />
    </Sheet>
  );
}

/** On the line above a thread's composer: a dot and a count per kind, as the desktop's pane header has it. Opens the sheet. */
export function BgChip({ items, onClick }: { items: BgItem[]; onClick: () => void }) {
  const all = counts(items);
  // Amber when only watchers run: they outlive the thread.
  const warn = all.every((c) => c.kind === "watch");
  return (
    <button className="bg-chip" aria-label={`In the background: ${all.map((c) => c.text).join(", ")}`} onClick={() => (haptic(5), onClick())}>
      <span className={`bg-dot${warn ? " warn" : ""}`} />
      {all.map((c) => (
        <span key={c.kind} className="g">
          <I n={ICONS[c.kind]} s="xs" />
          {c.n}
        </span>
      ))}
    </button>
  );
}
