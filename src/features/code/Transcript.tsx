import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState, type ReactNode } from "react";
import {
  ArrowDown,
  Bot,
  Brain,
  Check,
  ChevronRight,
  FilePen,
  FileText,
  FolderSearch,
  Globe,
  Info,
  Search,
  SquareTerminal,
  TriangleAlert,
  Wrench,
  X,
} from "lucide-react";
import clsx from "clsx";
import { useCode, type Item } from "./store";
import { Markdown } from "./Markdown";
import { Linkify } from "./Links";
import { Welcome } from "./Welcome";
import { HISTORY_PAGE, historyStart } from "./history";
import { canScrollFurther, followAfterScroll, isAwayFromBottom } from "./scrollFollow";
import { useCodeWeb } from "./styles";
import { bgNoteTitle, parseBgNote, type BgNote } from "./bgNote";
import { modelName } from "./names";
import { elapsed } from "../usage/toolStats";
import { buildDisplayRows, collapseTurns, describeStep, summarizeGroup, turnLabel } from "./workGroup";

const TOOL_ICONS: Record<string, typeof Bot> = {
  Read: FileText,
  Grep: Search,
  Glob: FolderSearch,
  Bash: SquareTerminal,
  Edit: FilePen,
  Write: FilePen,
  Agent: Bot,
  WebFetch: Globe,
  WebSearch: Globe,
};

function useTicker(on: boolean) {
  const [, set] = useState(0);
  useEffect(() => {
    if (!on) return;
    const t = setInterval(() => set((n) => n + 1), 1000);
    return () => clearInterval(t);
  }, [on]);
}

const secs = elapsed;

/**
 * Animated open/close via a grid-rows transition, so content height animates without measuring.
 * The content mounts the first time it opens (a long session's collapsed tool output would
 * otherwise all sit in the DOM) and stays mounted, so closing still animates.
 */
export function Collapse({
  open,
  children,
}: {
  open: boolean;
  children: ReactNode;
}) {
  const [mounted, setMounted] = useState(open);
  // Defer adding `.open` by one frame on the very first open so the browser paints the
  // collapsed 0fr / opacity 0 state first and runs the opening transition cleanly.
  const [shown, setShown] = useState(open);
  useEffect(() => {
    if (!open) {
      setShown(false);
      return;
    }
    if (!mounted) {
      setMounted(true);
      let raf2 = 0;
      const raf1 = requestAnimationFrame(() => {
        raf2 = requestAnimationFrame(() => setShown(true));
      });
      return () => {
        cancelAnimationFrame(raf1);
        cancelAnimationFrame(raf2);
      };
    }
    setShown(true);
  }, [open, mounted]);
  return (
    <div className={clsx("cw-collapse", shown && "open")}>
      <div>{mounted && children}</div>
    </div>
  );
}

type DiffRow = {
  t: "add" | "del" | "ctx" | "hunk";
  o?: number;
  n?: number;
  text: string;
};

function diffRows(diff: string): DiffRow[] {
  let oldN = 0;
  let newN = 0;
  const rows: DiffRow[] = [];
  for (const line of diff.split("\n")) {
    if (line.startsWith("---") || line.startsWith("+++")) continue;
    const h = /^@@ -(\d+)(?:,\d+)? \+(\d+)/.exec(line);
    if (h) {
      oldN = +h[1];
      newN = +h[2];
      rows.push({ t: "hunk", text: line });
    } else if (line.startsWith("+"))
      rows.push({ t: "add", n: newN++, text: line.slice(1) });
    else if (line.startsWith("-"))
      rows.push({ t: "del", o: oldN++, text: line.slice(1) });
    else rows.push({ t: "ctx", o: oldN++, n: newN++, text: line.slice(1) });
  }
  return rows;
}

export const DiffView = memo(function DiffView({ diff, max }: { diff: string; max?: number }) {
  const rows = useMemo(() => diffRows(diff), [diff]);
  const shown = max ? rows.slice(0, max) : rows;
  return (
    <div className="cw-diff">
      {shown.map((r, i) => (
        <div
          key={i}
          className={clsx("cw-diff-row", r.t)}
          style={{ animationDelay: `${Math.min(i, 30) * 12}ms` }}
        >
          <span className="ln">{r.o ?? ""}</span>
          <span className="ln">{r.n ?? ""}</span>
          <span className="sign">
            {r.t === "add" ? "+" : r.t === "del" ? "−" : ""}
          </span>
          <span className="txt">{r.text || " "}</span>
        </div>
      ))}
      {max && rows.length > max && (
        <div className="cw-diff-more">… {rows.length - max} more lines</div>
      )}
    </div>
  );
});

function diffStat(diff: string) {
  let a = 0;
  let d = 0;
  for (const l of diff.split("\n")) {
    if (l.startsWith("+") && !l.startsWith("+++")) a++;
    else if (l.startsWith("-") && !l.startsWith("---")) d++;
  }
  return { a, d };
}

/** True while the user has text marked, so click-to-toggle handlers don't fire at the end of a drag. */
const selecting = () => !!window.getSelection()?.toString();

/** Notices (e.g. "stopped background task …" with its whole command) stay at two lines; click to expand. */
function NoticeText({ text }: { text: string }) {
  const [open, setOpen] = useState(false);
  return (
    <span
      className={clsx("cw-notice-text", open && "open")}
      onClick={() => !selecting() && setOpen(!open)}
    >
      <Linkify text={text} />
    </span>
  );
}

// Rows are memoized on their item: items are immutable and a streamed token replaces only the
// item it belongs to, so the rest of a long transcript doesn't re-render on every token.
const ToolCard = memo(function ToolCard({ item }: { item: Extract<Item, { kind: "tool" }> }) {
  const running = item.ok === undefined;
  const isShell = item.name === "Bash";
  const [open, setOpen] = useState<boolean | null>(null);
  const expandShell = useCodeWeb((s) => s.expandShell);
  const expanded = open ?? (isShell && running && expandShell);
  useTicker(running);
  const Icon = TOOL_ICONS[item.name] ?? Wrench;
  const task = useCode((s) =>
    Object.values(s.tasks).find((t) => t.tool_id === item.key),
  );
  const openLog = useCode((s) => s.openTaskLog);
  const outRef = useRef<HTMLPreElement>(null);
  // Also on opening: the output only mounts then.
  useEffect(() => {
    if (outRef.current) outRef.current.scrollTop = outRef.current.scrollHeight;
  }, [item.output, expanded]);
  const stat = useMemo(() => (item.diff ? diffStat(item.diff) : null), [item.diff]);
  const command = (item.input as { command?: string } | null)?.command;
  const hasBody = !!item.output || !!item.diff || !!command;

  return (
    <div
      className={clsx(
        "cw-tool cw-enter",
        running && "running",
        item.ok === false && "failed",
        expanded && hasBody && "open",
      )}
    >
      <button
        className="cw-tool-head"
        onClick={() => hasBody && setOpen(!expanded)}
      >
        <span className="cw-tool-icon">
          <Icon size={14} />
        </span>
        <span className="cw-tool-name">{item.name}</span>
        <span className="cw-tool-title">
          <Linkify text={item.title} />
        </span>
        {task && (
          <span
            className="cw-chip clickable"
            title="Show its output"
            onClick={(e) => {
              e.stopPropagation();
              openLog(task.id);
            }}
          >
            {task.agent
              ? `${task.agent}${task.model ? ` · ${modelName(task.model, {})}` : ""} · ${task.tools ?? 0} tools`
              : "background"}
            {task.status === "running"
              ? task.last
                ? ` · ${task.last}`
                : " · running"
              : ` · ${task.status}`}
          </span>
        )}
        {stat && (
          <span className="cw-stat">
            <b className="add">+{stat.a}</b> <b className="del">−{stat.d}</b>
          </span>
        )}
        {(item.ended ?? Date.now()) - item.started > 0 && (
          <span className="cw-tool-meta">
            {secs((item.ended ?? Date.now()) - item.started)}
          </span>
        )}
        <span className="cw-tool-status">
          {running ? (
            <span className="cw-spinner" />
          ) : item.ok ? (
            <Check size={14} />
          ) : (
            <X size={14} />
          )}
        </span>
        {hasBody && (
          <ChevronRight
            size={14}
            className={clsx("cw-chev", expanded && "open")}
          />
        )}
      </button>
      <Collapse open={expanded && hasBody}>
        {item.diff ? (
          <DiffView diff={item.diff} />
        ) : (
          <pre ref={outRef} className={clsx("cw-tool-out", isShell && "shell")}>
            {command && <span className="cw-prompt">$ {command}</span>}
            <Linkify text={item.output} />
          </pre>
        )}
      </Collapse>
    </div>
  );
});

const Reasoning = memo(function Reasoning({ item }: { item: Extract<Item, { kind: "reasoning" }> }) {
  const [open, setOpen] = useState(useCodeWeb.getState().expandThinking);
  useTicker(item.streaming);
  const took = secs((item.ended ?? Date.now()) - item.started);
  return (
    <div className={clsx("cw-reason cw-enter", open && "open")}>
      <button className="cw-reason-head" onClick={() => setOpen(!open)}>
        <Brain size={14} />
        <span className={clsx(item.streaming && "cw-shimmer")}>
          {item.streaming ? "Thinking" : `Thought for ${took}`}
        </span>
        <ChevronRight size={13} className={clsx("cw-chev", open && "open")} />
      </button>
      <Collapse open={open}>
        <div className="cw-reason-body">
          <Linkify text={item.text} />
        </div>
      </Collapse>
    </div>
  );
});

function renderItem(it: Item, dark: boolean) {
  switch (it.kind) {
    case "user":
      return <UserRow key={it.key} item={it} />;
    case "text":
      return <TextRow key={it.key} item={it} dark={dark} />;
    case "reasoning":
      return <Reasoning key={it.key} item={it} />;
    case "tool":
      return <ToolCard key={it.key} item={it} />;
    case "notice":
      return <NoticeRow key={it.key} item={it} />;
  }
}

const WorkGroupRow = memo(function WorkGroupRow({
  items,
  start,
  end,
  active,
  dark,
}: {
  items: Item[];
  start: number;
  end: number;
  active: boolean;
  dark: boolean;
}) {
  const [open, setOpen] = useState(false);

  const summary = useMemo(() => summarizeGroup(items, start, end), [items, start, end]);

  let headContent: ReactNode;
  if (active) {
    headContent = (
      <>
        <span className="cw-spinner cw-work-spinner" aria-hidden="true" />
        <span className="cw-work-label cw-shimmer">{describeStep(summary.lastStep)}</span>
        <ChevronRight size={14} className={clsx("cw-chev", open && "open")} />
      </>
    );
  } else {
    const count = summary.toolCount || summary.stepCount;
    const unit = summary.toolCount ? (count === 1 ? "tool call" : "tool calls") : count === 1 ? "step" : "steps";
    headContent = (
      <>
        <span className="cw-work-label">{`${count} ${unit}`}</span>
        <ChevronRight size={14} className={clsx("cw-chev", open && "open")} />
      </>
    );
  }

  return (
    <div
      className={clsx(
        "cw-work cw-enter",
        active && "active",
        !active && "done",
        open && "open",
      )}
    >
      <button
        type="button"
        className={clsx("cw-work-head", active ? "live" : "done")}
        onClick={() => !selecting() && setOpen((v) => !v)}
      >
        {headContent}
      </button>
      <Collapse open={open}>
        <div className="cw-work-body">
          {items.slice(start, end + 1).map((it) => renderItem(it, dark))}
        </div>
      </Collapse>
    </div>
  );
});

const UserRow = memo(function UserRow({ item }: { item: Extract<Item, { kind: "user" }> }) {
  const setPreview = useCode((s) => s.setPreview);
  return (
    <div className="cw-user cw-enter">
      <div className="cw-user-bubble">
        {item.images && (
          <div className="cw-user-images">
            {item.images.map((u, i) => (
              <img
                key={i}
                src={u}
                alt=""
                onClick={() => setPreview({ images: item.images!, index: i })}
                title="Preview"
              />
            ))}
          </div>
        )}
        <Linkify text={item.text} />
      </div>
    </div>
  );
});

const TextRow = memo(function TextRow({ item, dark }: { item: Extract<Item, { kind: "text" }>; dark: boolean }) {
  return (
    <div className={clsx("cw-assistant cw-enter", item.streaming && "streaming")}>
      <Markdown text={item.text} dark={dark} streaming={item.streaming} />
    </div>
  );
});

/** A finished/stopped background task: one line, click for its command and output. */
function BgNoteRow({ note }: { note: BgNote }) {
  const [open, setOpen] = useState(false);
  const failed = note.code !== null && note.code !== 0;
  const Icon = failed ? X : note.code === null ? Info : Check;
  return (
    <div className={clsx("cw-notice cw-bgnote cw-enter", failed ? "error" : "info", open && "open")}>
      <Icon size={13} />
      <span className="cw-bgnote-main" onClick={() => !selecting() && setOpen(!open)}>
        <span className="cw-bgnote-title">{bgNoteTitle(note)}</span>
        {open && (
          <>
            <code className="cw-bgnote-cmd">{note.cmd}</code>
            {note.output && <pre className="cw-bgnote-out">{note.output}</pre>}
          </>
        )}
      </span>
    </div>
  );
}

const NoticeRow = memo(function NoticeRow({ item }: { item: Extract<Item, { kind: "notice" }> }) {
  const bg = item.tone === "info" ? parseBgNote(item.text) : null;
  if (bg) return <BgNoteRow note={bg} />;
  return (
    <div className={clsx("cw-notice cw-enter", item.tone)}>
      {item.tone === "error" ? <TriangleAlert size={13} /> : <Info size={13} />}
      <NoticeText text={item.text} />
    </div>
  );
});

/** No turn has run yet: the welcome screen is showing. */
export function useFresh() {
  return useCode(
    (s) =>
      !s.busy &&
      !s.items.some(
        (i) => i.kind === "user" || i.kind === "text" || i.kind === "tool",
      ),
  );
}

export const Transcript = memo(function Transcript({ dark }: { dark: boolean }) {
  const allItems = useCode((s) => s.items);
  const busy = useCode((s) => s.busy);
  const compactTools = useCodeWeb((s) => s.compactTools);
  const showBgNotes = useCodeWeb((s) => s.showBgNotes);
  const fresh = useFresh();
  const items = useMemo(
    () => (showBgNotes ? allItems : allItems.filter((i) => !(i.kind === "notice" && i.tone === "info" && parseBgNote(i.text)))),
    [allItems, showBgNotes],
  );
  const turnEnds = useCode((s) => s.turnEnds);
  const [expandedTurns, setExpandedTurns] = useState<ReadonlySet<string>>(() => new Set());
  const rows = useMemo(
    () => collapseTurns(items, buildDisplayRows(items, busy, compactTools), busy, turnEnds, expandedTurns),
    [items, busy, compactTools, turnEnds, expandedTurns],
  );
  const scroller = useRef<HTMLDivElement>(null);
  const inner = useRef<HTMLDivElement>(null);
  const stick = useRef(true);
  const lastTop = useRef(0);
  const scrollIntent = useRef(0);
  const touchY = useRef<number | undefined>(undefined);
  const lastUser = useRef<string | undefined>(undefined);
  const [away, setAway] = useState(false);
  const head = rows[0]?.key;
  const [history, setHistory] = useState(() => ({ head, start: historyStart(rows.length) }));
  const start = historyStart(rows.length, history.head === head ? history.start : undefined);
  if (history.head !== head || history.start !== start) setHistory({ head, start });
  const prepend = useRef<{ row: Element; top: number } | null>(null);
  useLayoutEffect(() => {
    const el = scroller.current;
    if (el && prepend.current) {
      const { row: anchor, top } = prepend.current;
      // Mounted rows have real heights, so the previous first row can be anchored
      // directly, without estimates that change later as the page is revealed.
      el.scrollTo({ top: el.scrollTop + anchor.getBoundingClientRect().top - top, behavior: "instant" });
      prepend.current = null;
    }
  }, [start]);

  const updateAway = () => {
    const el = scroller.current;
    setAway(!!el && isAwayFromBottom(stick.current, el.scrollHeight - el.scrollTop - el.clientHeight));
  };

  // ResizeObserver and token commits often arrive together. Read scrollHeight and
  // write scrollTop once per frame, never from inside the observer's layout phase.
  const followFrame = useRef(0);
  const follow = () => {
    followFrame.current ||= requestAnimationFrame(() => {
      followFrame.current = 0;
      if (stick.current) toBottom();
      updateAway();
    });
  };

  // Streaming follows instantly; only an explicit Jump to latest animates.
  const toBottom = (behavior: ScrollBehavior = "instant") => {
    const el = scroller.current;
    if (el) el.scrollTo({ top: el.scrollHeight, behavior });
  };

  const scrolling = (direction: number) => {
    scrollIntent.current = Math.sign(direction);
    const el = scroller.current;
    if (direction <= 0) {
      const wasFollowing = stick.current;
      stick.current = false;
      cancelAnimationFrame(followFrame.current);
      followFrame.current = 0;
      // Cancel an in-flight Jump to latest animation before native wheel/touch
      // scrolling starts. Otherwise it can keep dragging the reader downward.
      if (wasFollowing && el) el.scrollTo({ top: el.scrollTop, behavior: "instant" });
    } else if (el && el.scrollHeight - el.scrollTop - el.clientHeight <= 2) {
      stick.current = true;
    }
    updateAway();
  };

  useEffect(() => {
    // A newly sent message always snaps back to the bottom, even if scrolled up.
    let user: string | undefined;
    for (let i = items.length - 1; i >= 0 && !user; i--)
      if (items[i].kind === "user") user = items[i].key;
    if (user !== lastUser.current) {
      stick.current = true;
      scrollIntent.current = 0;
      lastUser.current = user;
      setAway(false);
    }
    if (stick.current) {
      // Long-running panes need the same bound as restored ones. Only retire old
      // rows while following, never while the user is reading earlier history.
      const latest = historyStart(rows.length, start, true);
      if (latest !== start) setHistory({ head, start: latest });
      follow();
    }
  }, [items, rows.length]);

  // Follow growing content, and refresh the jump button on content/pane resizing
  // even while paused (collapsing output can make the transcript fit again).
  useEffect(() => {
    const box = inner.current;
    if (!box) return;
    const ro = new ResizeObserver(follow);
    ro.observe(box);
    // Height-only pane resizing doesn't necessarily resize the content itself.
    if (scroller.current) ro.observe(scroller.current);
    return () => {
      ro.disconnect();
      cancelAnimationFrame(followFrame.current);
      followFrame.current = 0;
    };
  }, []);

  // Wheel over a nested scroll box (tool output, diff) that hit its start or end keeps
  // scrolling the transcript, instead of staying latched to the box until the pointer leaves it.
  useEffect(() => {
    const el = scroller.current;
    if (!el) return;
    const onWheel = (e: WheelEvent) => {
      if (e.ctrlKey || e.metaKey || !e.deltaY || Math.abs(e.deltaX) > Math.abs(e.deltaY)) return;
      let nested = false;
      for (let n = e.target instanceof Element ? e.target : null; n && n !== el; n = n.parentElement) {
        if (n.scrollHeight - n.clientHeight <= 1 || !/(auto|scroll)/.test(getComputedStyle(n).overflowY)) continue;
        if (canScrollFurther(n.scrollTop, n.scrollHeight, n.clientHeight, e.deltaY)) return;
        nested = true;
      }
      if (!nested) return;
      e.preventDefault();
      const unit = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? el.clientHeight : 1;
      el.scrollTop += e.deltaY * unit;
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, []);

  return (
    <div
      className="cw-scroll"
      ref={scroller}
      tabIndex={0}
      onClickCapture={(e) => {
        // Opening or closing a tool call or compacted work group stops following the bottom,
        // so the header stays put and the content below is pushed down instead of up.
        if ((e.target as Element).closest?.(".cw-tool-head, .cw-work-head")) scrolling(0);
      }}
      onWheel={(e) => {
        if (!e.ctrlKey && !e.metaKey && e.deltaY) scrolling(e.deltaY);
      }}
      onPointerDown={(e) => {
        // Scrollbar dragging does not emit wheel events. Pause before it starts;
        // subsequent downward movement to the bottom may resume following.
        if (e.target === e.currentTarget) scrolling(0);
      }}
      onTouchStart={(e) => {
        touchY.current = e.touches[0]?.clientY;
        scrolling(0);
      }}
      onTouchMove={(e) => {
        const y = e.touches[0]?.clientY;
        if (y !== undefined && touchY.current !== undefined && y !== touchY.current)
          scrolling(touchY.current - y);
        touchY.current = y;
      }}
      onKeyDown={(e) => {
        if ((e.target as HTMLElement).closest("input, textarea, [contenteditable=true]")) return;
        if (["ArrowUp", "PageUp", "Home"].includes(e.key) || (e.key === " " && e.shiftKey)) scrolling(-1);
        else if (["ArrowDown", "PageDown", "End", " "].includes(e.key)) scrolling(1);
      }}
      onScroll={(e) => {
        const el = e.currentTarget;
        const dist = el.scrollHeight - el.scrollTop - el.clientHeight;
        stick.current = followAfterScroll(stick.current, lastTop.current, el.scrollTop, dist, scrollIntent.current);
        lastTop.current = el.scrollTop;
        updateAway();
      }}
    >
      {fresh && <Welcome />}
      <div className="cw-transcript" ref={inner}>
        {start > 0 && (
          <button
            className="cw-history-more"
            onClick={() => {
              const el = scroller.current;
              if (!el) return;
              stick.current = false;
              scrollIntent.current = -1;
              updateAway();
              const row = inner.current?.children[1];
              if (row) prepend.current = { row, top: row.getBoundingClientRect().top };
              setHistory({ head, start: Math.max(0, start - HISTORY_PAGE) });
            }}
          >
            Show earlier messages ({start})
          </button>
        )}
        {rows.slice(start).map((row) => {
          switch (row.kind) {
            case "item":
              return renderItem(items[row.index], dark);
            case "work":
              return (
                <WorkGroupRow
                  key={row.key}
                  items={items}
                  start={row.start}
                  end={row.end}
                  active={row.active}
                  dark={dark}
                />
              );
            case "turn": {
              const open = expandedTurns.has(row.key);
              return (
                <div key={row.key} className="cw-work done cw-enter">
                  <button
                    type="button"
                    className="cw-work-head done"
                    aria-expanded={open}
                    onClick={() => {
                      if (selecting()) return;
                      const next = new Set(expandedTurns);
                      if (!next.delete(row.key)) next.add(row.key);
                      setExpandedTurns(next);
                    }}
                  >
                    <span className="cw-work-label">{turnLabel(row.ms, row.steps)}</span>
                    <ChevronRight size={14} className={clsx("cw-chev", open && "open")} />
                  </button>
                </div>
              );
            }
            case "working":
              return (
                <div key={row.key} className="cw-working cw-enter">
                  <span className="cw-spinner cw-work-spinner" aria-hidden="true" />
                  <span className="cw-shimmer">Working…</span>
                </div>
              );
          }
        })}
        <div style={{ height: 1 }} />
      </div>
      {away && (
        <div className="cw-jump-wrap">
          <button
            className="cw-jump"
            aria-label="Jump to latest"
            title="Jump to latest"
            onClick={() => {
              stick.current = true;
              scrollIntent.current = 0;
              setAway(false);
              setHistory({ head, start: historyStart(rows.length) });
              toBottom("smooth");
            }}
          >
            <ArrowDown size={16} />
          </button>
        </div>
      )}
    </div>
  );
});
