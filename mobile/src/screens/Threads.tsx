import { useCallback, useMemo, useRef, useState, type ReactNode } from "react";
import type { DesktopClient } from "../client";
import { ago, go, haptic, useClient, useTick } from "../hooks";
import { has } from "../features";
import { ConnStrip, Empty, FoldSec, LT, Row, Sec, Seg, Sheet } from "../ui/kit";
import { I, PMark, Spin } from "../ui/icons";
import { togglePin, useMarks } from "../ui/marks";
import { sectionOpen, toggleSection, useSections } from "../ui/sections";
import { canArchive, canSettle, groupThreads, matchesItem, projectsOf, threadItems, type GroupBy, type ThreadItem } from "../ui/threadList";
import { usePullToRefresh } from "../ui/pull";
import { UsageButton } from "../ui/UsageSheet";
import { PrChip } from "../ui/ExtraBits";

/** Highlights `q`'s words in `text` (`.hlq`). */
export function Hl({ text, q }: { text: string; q: string }) {
  const words = q.trim().split(/\s+/).filter(Boolean).map((w) => w.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"));
  if (!words.length) return <>{text}</>;
  const parts = text.split(new RegExp(`(${words.join("|")})`, "gi"));
  return <>{parts.map((p, i) => (i % 2 ? <span key={i} className="hlq">{p}</span> : p))}</>;
}

/** The status mark before a row's line: a spinner while working, a dot when it needs you. */
export const StatusMark = ({ it }: { it: ThreadItem }) => (it.section === "work" ? <Spin /> : it.section === "need" ? <span className="dot warn" /> : null);

type Act = { cls: string; icon: "check" | "archive" | "stop" | "pin" | "reload"; label: string; run: () => void };

/** One thread row (desktop sidebar anatomy) with swipe actions behind it: left reveals Allow, Settle or Bring back, right Pin/Archive, Archive/Stop or Restore. */
export function ThreadRow({ it, client, q = "", acts = true, dim }: { it: ThreadItem; client: DesktopClient; q?: string; acts?: boolean; dim?: boolean }) {
  const fg = useRef<HTMLDivElement>(null);
  const drag = useRef<{ x: number; y: number; base: number; dx: number; on: boolean } | null>(null);
  const [x, setX] = useState(0);
  const swiped = useRef(false);
  const pane = it.pane;
  const req = (t: "approve" | "decline" | "interrupt") => {
    if (!pane) return;
    haptic(t === "approve" ? [10, 30, 10] : 8);
    void client.request(t === "interrupt" ? { t, paneId: pane.id } : { t, paneId: pane.id, order: pane.request?.order?.id }).catch(() => {});
  };
  const settle = (settled: boolean) => {
    haptic(8);
    void client.request({ t: "thread.settle", key: it.key, settled }).catch(() => {});
  };
  const archive = (restore: boolean) => {
    haptic(8);
    for (const paneId of it.agents) void client.request({ t: "pane.archive", paneId, restore }).catch(() => {});
  };
  const left: Act[] =
    it.section === "archived"
      ? []
      : it.ask === "approval"
        ? [{ cls: "ap", icon: "check", label: "Allow", run: () => req("approve") }]
        : canSettle(it) && has(client.getState(), "settle", null, it.machineId)
          ? [it.section === "settled" ? { cls: "rd", icon: "reload", label: "Bring back", run: () => settle(false) } : { cls: "rd", icon: "check", label: "Settle", run: () => settle(true) }]
          : [];
  const right: Act[] = [];
  if (it.section === "archived") right.push({ cls: "ar", icon: "archive", label: "Restore", run: () => archive(true) });
  else {
    if (it.section !== "work") right.push({ cls: "ar", icon: "pin", label: it.pinned ? "Unpin" : "Pin", run: () => togglePin(it.key) });
    if (canArchive(it)) right.push({ cls: "dn", icon: "archive", label: "Archive", run: () => archive(false) });
    if (it.section === "work" && pane) right.push({ cls: "st", icon: "stop", label: "Stop", run: () => req("interrupt") });
  }
  /** How far it opens to each side: 76 px an action (`.bk button`). */
  const room = { left: left.length * 76, right: right.length * 76 };
  const set = (v: number) => {
    setX(v);
    if (fg.current) fg.current.style.transform = v ? `translateX(${v}px)` : "";
  };
  const tap = (a: Act) => {
    a.run();
    set(0);
  };
  return (
    <div className={`tr${dim ? " dim" : ""}`}>
      <div className="bk" aria-hidden={x === 0}>
        <div className="L">
          {left.map((a) => (
            <button key={a.label} className={a.cls} tabIndex={x > 0 ? 0 : -1} onClick={() => tap(a)}>
              <I n={a.icon} />
              {a.label}
            </button>
          ))}
        </div>
        <div className="R">
          {right.map((a) => (
            <button key={a.label} className={a.cls} tabIndex={x < 0 ? 0 : -1} onClick={() => tap(a)}>
              <I n={a.icon} />
              {a.label}
            </button>
          ))}
        </div>
      </div>
      <div
        ref={fg}
        className="fg"
        role="button"
        tabIndex={0}
        onPointerDown={(e) => {
          if ((e.target as HTMLElement).closest("button")) return;
          drag.current = { x: e.clientX, y: e.clientY, base: x, dx: 0, on: false };
        }}
        onPointerMove={(e) => {
          const d = drag.current;
          if (!d) return;
          const dx = e.clientX - d.x;
          const dy = e.clientY - d.y;
          if (!d.on) {
            if (Math.abs(dx) > 8 && Math.abs(dx) > Math.abs(dy)) {
              d.on = true;
              fg.current?.parentElement?.classList.add("drag");
              (e.currentTarget as HTMLElement).setPointerCapture?.(e.pointerId);
            } else return;
          }
          d.dx = dx;
          const v = Math.max(room.right && -room.right - 18, Math.min(room.left && room.left + 24, d.base + dx));
          if (fg.current) fg.current.style.transform = `translateX(${v}px)`;
        }}
        onPointerUp={() => {
          const d = drag.current;
          drag.current = null;
          fg.current?.parentElement?.classList.remove("drag");
          if (!d?.on) return;
          swiped.current = true;
          setTimeout(() => (swiped.current = false), 50);
          const v = d.base + d.dx;
          const snap = room.right && v < -50 ? -room.right : room.left && v > 50 ? room.left : 0;
          if (snap) haptic(6);
          set(snap);
        }}
        onPointerCancel={() => {
          drag.current = null;
          fg.current?.parentElement?.classList.remove("drag");
          set(x);
        }}
        onClick={() => {
          if (swiped.current) return;
          if (x) return set(0);
          haptic(5);
          go(it.path);
        }}
      >
        <div className="r1">
          <span className="wsav">{it.ws[0]?.toUpperCase()}</span>
          <span className="ws">
            {it.ws}
            {it.machine && <i> · {it.machine}</i>}
          </span>
          {it.pinned && <I n="pin" s="xs" style={{ color: "var(--subtle)", width: 11, height: 11 }} />}
          {it.pr && <PrChip pr={it.pr} />}
          <span className="tm">{ago(it.updatedAt)}</span>
        </div>
        <div className="r2">
          <span className="t">
            <Hl text={it.title} q={q} />
          </span>
          <PMark p={it.mark} px={15} className="pv" />
        </div>
        <div className="r3">
          <span className={`s${it.section === "need" ? " need" : ""}`}>
            <StatusMark it={it} />
            <span className={`ell${it.bad ? " badc" : ""}`}>
              {it.line}
              {it.code && (
                <>
                  {" "}
                  <code>{it.code}</code>
                </>
              )}
              {it.step && <span style={{ color: "var(--subtle)" }}> · {it.step}</span>}
              {it.subs > 0 && <span style={{ color: "var(--subtle)" }}> · {it.subs} sub-thread{it.subs === 1 ? "" : "s"}</span>}
            </span>
          </span>
        </div>
        {acts && it.ask === "approval" && pane && (
          <div className="acts">
            <button className="btn sm line" onClick={() => req("decline")}>
              Deny
            </button>
            <button className="btn sm pri" onClick={() => req("approve")}>
              Allow
            </button>
          </div>
        )}
      </div>
    </div>
  );
}

/** Rows of a group, in a `.trs` list. */
export const ThreadRows = ({ items, client, q, dim }: { items: ThreadItem[]; client: DesktopClient; q?: string; dim?: boolean }) => (
  <div className="trs">
    {items.map((it) => (
      <ThreadRow key={it.key} it={it} client={client} q={q} dim={dim} />
    ))}
  </div>
);

/** The Threads tab: every agent and Home task as one list, by what needs you. */
export function Threads({ client }: { client: DesktopClient }) {
  const state = useClient(client);
  const marks = useMarks();
  useTick(30_000);
  const [searching, setSearching] = useState(false);
  const [q, setQ] = useState("");
  const [filter, setFilter] = useState(false);
  const [project, setProject] = useState<string | null>(null);
  const [by, setBy] = useState<GroupBy>("status");
  const sections = useSections();
  const scroller = useRef<HTMLDivElement>(null);
  const ptr = useRef<HTMLDivElement>(null);
  const refresh = useCallback(() => client.request({ t: "panes.get" }).catch(() => client.reconnect()), [client]);
  usePullToRefresh(scroller, ptr, refresh);

  const items = useMemo(() => threadItems(state.panes, marks.pinned).filter((it) => !it.home), [state.panes, marks]);
  const groups = groupThreads(items, by, project);
  const offline = state.socket !== "open";
  const connected = state.socket === "open" && state.desktopOnline !== null;

  const header = (
    <LT
      t="Threads"
      r={
        <>
          <button className="ib" aria-label="Search" onClick={() => (haptic(5), setSearching(true))}>
            <I n="search" />
          </button>
          <button className="ib" aria-label="Filter" onClick={() => (haptic(5), setFilter(true))}>
            <I n="filter" />
            {(project || by !== "status") && <span className="bdg" style={{ background: "var(--accent)" }} />}
          </button>
          <UsageButton client={client} />
        </>
      }
    />
  );

  if (searching) return <Search client={client} items={items} q={q} setQ={setQ} onCancel={() => (setSearching(false), setQ(""))} />;

  let body: ReactNode;
  if (!items.length && connected)
    body = (
      <Empty i="msg" t="No threads yet" p="Start one here or in winfer on your computer. It shows up live.">
        <button className="btn pri" onClick={() => go("/start")}>
          <I n="plus" s="s" />
          Start a thread
        </button>
      </Empty>
    );
  else if (!items.length) body = <div className="load"><span className="spin" /> Connecting…</div>;
  else
    body = (
      <div className="scroll" ref={scroller}>
        {!groups.some((g) => !g.quiet) && <div className="note" style={{ paddingTop: 16 }}>{project ? `Nothing open in ${project}.` : "No open threads."}</div>}
        {groups.map((g) => {
          const open = sectionOpen(g.key, sections);
          return (
            <div key={g.key}>
              <FoldSec t={g.label} n={g.items.length} need={g.need} open={open} onToggle={() => toggleSection(g.key)} />
              {open && <ThreadRows items={g.items} client={client} dim={offline || g.quiet} />}
            </div>
          );
        })}
        {offline && <div className="note" style={{ textAlign: "center", paddingTop: 12 }}>Showing what you saw last</div>}
        <div style={{ height: 12 }} />
      </div>
    );

  const projects = projectsOf(items);
  return (
    <>
      {header}
      <ConnStrip client={client} />
      <div className="ptr" ref={ptr} aria-hidden>
        <I n="refresh" s="s" />
      </div>
      {body}
      {filter && (
        <Sheet label="Show" title="Show" onClose={() => setFilter(false)}>
          <div className="scroll">
            <Sec t="Projects" />
            <div className="rows noic">
              {[null, ...projects].map((p) => (
                <Row key={p ?? "*"} l={p ?? "All projects"} c={project === p ? <I n="check" className="acc" /> : undefined} chev={false} onClick={() => (setProject(p), setFilter(false))} />
              ))}
            </div>
            <Sec t="Group by" />
            <Seg<GroupBy>
              value={by}
              onChange={setBy}
              options={[
                { v: "status", l: "Status" },
                { v: "project", l: "Project" },
                { v: "machine", l: "Machine" },
              ]}
            />
            <div style={{ height: 8 }} />
          </div>
        </Sheet>
      )}
    </>
  );
}

/** Search: threads by title and project, then what was said in loaded threads, then projects. */
function Search({ client, items, q, setQ, onCancel }: { client: DesktopClient; items: ThreadItem[]; q: string; setQ: (v: string) => void; onCancel: () => void }) {
  const state = useClient(client);
  const words = q.trim().toLowerCase();
  const hits = words ? items.filter((it) => matchesItem(it, q)) : [];
  const inMessages = words
    ? items.flatMap((it) => {
        if (!it.pane || hits.includes(it)) return [];
        const m = state.threads[it.pane.id]?.messages.find((x) => (x.role === "user" || x.role === "assistant") && x.text.toLowerCase().includes(words));
        if (!m) return [];
        const at = m.text.toLowerCase().indexOf(words);
        const snip = `${at > 30 ? "…" : ""}${m.text.slice(Math.max(0, at - 30), at + words.length + 40).replace(/\s+/g, " ")}…`;
        return [{ it, snip }];
      })
    : [];
  const projects = words ? state.workspaces.filter((w) => w.name.toLowerCase().includes(words)) : [];
  return (
    <>
      <div className="hdr">
        <label className="search" style={{ flex: 1, margin: "0 0 0 10px" }}>
          <I n="search" />
          <input autoFocus value={q} onChange={(e) => setQ(e.target.value)} placeholder="Search threads, projects, messages" enterKeyHint="search" inputMode="search" />
        </label>
        <button className="btn ghost sm" style={{ height: 44 }} onClick={onCancel}>
          Cancel
        </button>
      </div>
      <div className="scroll">
        {hits.length > 0 && (
          <>
            <Sec t="Threads" n={hits.length} />
            <div className="trs">
              {hits.map((it) => (
                <ThreadRow key={it.key} it={it} client={client} q={q} acts={false} />
              ))}
            </div>
          </>
        )}
        {inMessages.length > 0 && (
          <>
            <Sec t="In messages" n={inMessages.length} />
            <div className="rows">
              {inMessages.map(({ it, snip }) => (
                <Row key={it.key} i="msg" l={it.title} d={<Hl text={snip} q={q} />} onClick={() => go(it.path)} />
              ))}
            </div>
          </>
        )}
        {projects.length > 0 && (
          <>
            <Sec t="Projects" />
            <div className="rows">
              {projects.map((w) => {
                const n = items.filter((it) => it.ws === w.name).length;
                return <Row key={w.id} i="folder" l={w.name} d={`${w.machineName ?? state.welcome?.desktop ?? "This computer"} · ${n} thread${n === 1 ? "" : "s"}`} onClick={() => go(`/project/${encodeURIComponent(w.id)}`)} />;
              })}
            </div>
          </>
        )}
        {words && !hits.length && !inMessages.length && !projects.length && <Empty i="search" t="No matches" p="Try another word, or open a thread so its messages can be searched." />}
      </div>
    </>
  );
}
