// The Overview tab (counts, projects, machines, usage, what runs in the background) and a
// project's page (its tools: browser, terminal, files, devices; and its threads).
import { useMemo, useState } from "react";
import type { ClientState, DesktopClient } from "../client";
import { go, useClient } from "../hooks";
import { forMachine } from "../multi";
import { activeIsServer } from "../pairing";
import type { Pane, PanelInfo, PullRequest, Workspace, WorkspaceTabs } from "../protocol";
import { prLook } from "../ui/extras";
import { I, PMark, Spin } from "../ui/icons";
import { ConnStrip, Empty, Hdr, LT, Row, Sec } from "../ui/kit";
import { useMarks } from "../ui/marks";
import { inProject, threadItems, type ThreadItem } from "../ui/threadList";
import { openTool } from "../ui/tools";
import { UsageButton, UsageSheet } from "../ui/UsageSheet";
import { shortWindow, useUsage, windowName } from "../ui/usage";
import { linkState } from "./common";
import { call, usePoll } from "./panelKit";
import { BgRows, type BgTask } from "./Background";
import { transcriptMachines } from "./Transcripts";
import { ThreadRows } from "./Threads";

/** A pane's workspace (older desktops send only its name). */
export function paneWorkspace(state: ClientState, pane: Pane): Workspace | undefined {
  return state.workspaces.find((w) => w.id === pane.workspaceId) ?? state.workspaces.find((w) => w.name === pane.workspace && w.machine === pane.machine);
}

/** The project has tools on the phone: a desktop's (servers have no side panel). */
export function hasPanel(state: ClientState, pane: Pane): boolean {
  return !!paneWorkspace(state, pane) && !forMachine(state, pane.machine).welcome?.server;
}

const threads = (n: number) => (n === 1 ? "1 thread" : `${n} threads`);

/** Needs-you, working and ready counts as the mockup's `.cnt`. */
function Counts({ items }: { items: ThreadItem[] }) {
  const n = items.filter((t) => t.section === "need").length;
  const w = items.filter((t) => t.section === "work").length;
  const r = items.filter((t) => t.section === "ready").length;
  return (
    <span className="cnt">
      {n > 0 && (
        <span className="warnc">
          <span className="dot warn" />
          {n}
        </span>
      )}
      {w > 0 && (
        <span>
          <Spin px={11} />
          {w}
        </span>
      )}
      {r > 0 && (
        <span>
          <span className="dot ok" />
          {r}
        </span>
      )}
    </span>
  );
}

const Wsav = ({ name }: { name: string }) => (
  <span className="wsav" style={{ width: 22, height: 22, fontSize: 11, borderRadius: 7 }}>
    {name[0]?.toUpperCase()}
  </span>
);

export function Overview({ client }: { client: DesktopClient }) {
  const all = useClient(client);
  const marks = useMarks();
  const usage = useUsage(client).providers;
  const [usageOpen, setUsageOpen] = useState(false);
  const items = useMemo(() => threadItems(all.panes, marks.pinned), [all.panes, marks]);
  const count = (s: ThreadItem["section"]) => items.filter((t) => t.section === s && !t.home).length;
  const several = all.machines.length > 1;
  const server = all.welcome?.server ?? activeIsServer();

  // Machines: each paired one, or this single link.
  const machines = several
    ? all.machines.map((m) => ({ id: m.id, name: m.name, server: !!m.welcome?.server, up: linkState(forMachine(all, m.id)) === "online", n: all.panes.filter((p) => p.machine === m.id && !p.archived).length }))
    : [{ id: "", name: all.welcome?.desktop ?? (server ? "Server" : "Your computer"), server, up: linkState(all) === "online", n: all.panes.filter((p) => !p.archived).length }];

  // What runs in the background, under the thread it belongs to.
  const running = items.flatMap((t) => {
    const mine: BgTask[] = all.panes
      .filter((p) => p.id === t.pane?.id || t.agents.includes(p.id))
      .flatMap((p) => (p.background ?? []).map((b) => ({ ...b, paneId: p.id })));
    return mine.length ? [{ thread: t, mine }] : [];
  });
  const total = running.reduce((n, g) => n + g.mine.length, 0);

  return (
    <>
      <LT
        t="Overview"
        r={<UsageButton client={client} />}
      />
      <ConnStrip client={client} />
      <div className="scroll">
        <div className="kpis">
          {(["need", "work", "ready"] as const).map((s) => (
            <button key={s} onClick={() => go("/")}>
              <b>{count(s)}</b>
              <span>{s === "need" ? "Need you" : s === "work" ? "Working" : "Ready"}</span>
            </button>
          ))}
        </div>
        {total > 0 && (
          <>
            <Sec t="Running in the background" n={total} />
            {running.map(({ thread, mine }) => (
              <section key={thread.key}>
                <button className="bg-from" onClick={() => go(thread.path)}>
                  <span>{[thread.title, thread.home ? null : thread.ws, several ? thread.machine : null].filter(Boolean).join(" · ")}</span>
                  <I n="right" />
                </button>
                <BgRows client={client} paneId="" items={mine} ready={linkState(all) === "online"} onThread={() => go(thread.path)} />
              </section>
            ))}
          </>
        )}
        <Sec t="Projects" n={all.workspaces.length} />
        {all.workspaces.length === 0 ? (
          <div className="note">{linkState(all) === "online" ? "No projects open yet." : "Projects show once your computer is back online."}</div>
        ) : (
          <div className="rows">
            {all.workspaces.map((w) => {
              const mine = items.filter((t) => inProject(t, w));
              return (
                <Row
                  key={w.id}
                  icon={<Wsav name={w.name} />}
                  l={w.name}
                  d={[several ? w.machineName : null, threads(mine.length)].filter(Boolean).join(" · ")}
                  c={
                    <>
                      <Counts items={mine} />
                      <I n="right" className="chv" />
                    </>
                  }
                  onClick={() => go(`/project/${encodeURIComponent(w.id)}`)}
                />
              );
            })}
          </div>
        )}
        {transcriptMachines(all).length > 0 && (
          <>
            <Sec t="Transcripts" />
            <div className="rows">
              <Row i="mic" l="Transcripts" d="Record, sum up, ask about what was said" onClick={() => go("/transcripts")} />
            </div>
          </>
        )}
        <Sec t="Machines" />
        <div className="rows">
          {machines.map((m) => (
            <Row
              key={m.id || "this"}
              i={m.server ? "server" : "laptop"}
              l={m.name}
              d={m.up ? `${m.server ? "Server" : "Desktop"} · ${threads(m.n)}` : "Offline · threads paused"}
              v={<span className={`dot${m.up ? " ok" : ""}`} />}
              onClick={() => go(m.id ? `/settings/machine/${encodeURIComponent(m.id)}` : "/settings/machines")}
            />
          ))}
        </div>
        {usage && usage.length > 0 && (
          <>
            <Sec t="Usage" />
            <div className="rows">
              {usage.map((p) => {
                const w = shortWindow(p);
                const left = w ? Math.round(w.left) : null;
                return (
                  <Row
                    key={p.id}
                    icon={<PMark p={p.id} px={18} />}
                    l={p.name}
                    d={w ? `${p.accounts.length > 1 ? `${p.accounts.length} accounts` : "Account 1"} · ${windowName(w)} ${left}% left` : "No limits reported"}
                    c={
                      <>
                        {left !== null && (
                          <span className={`mini${left < 40 ? " low" : ""}`}>
                            <i style={{ width: `${left}%` }} />
                          </span>
                        )}
                        <I n="right" className="chv" />
                      </>
                    }
                    onClick={() => setUsageOpen(true)}
                  />
                );
              })}
            </div>
          </>
        )}
        <div style={{ height: 14 }} />
      </div>
      {usageOpen && <UsageSheet client={client} onClose={() => setUsageOpen(false)} />}
    </>
  );
}

const hostOf = (url: string) => {
  try {
    const u = new URL(url);
    return u.protocol === "about:" ? url : u.host + (u.pathname === "/" ? "" : u.pathname);
  } catch {
    return url;
  }
};

/** A project: its tools and threads; + starts a thread in it. */
export function Project({ client, workspaceId }: { client: DesktopClient; workspaceId: string }) {
  const all = useClient(client);
  const marks = useMarks();
  const ws = all.workspaces.find((w) => w.id === workspaceId);
  const state = forMachine(all, ws?.machine);
  const online = linkState(state) === "online";
  const server = state.welcome?.server ?? activeIsServer();
  const [info, setInfo] = useState<PanelInfo | null>(null);
  const [tabs, setTabs] = useState<WorkspaceTabs | null>(null);
  const [docs, setDocs] = useState<number | null>(null);
  const [err, setErr] = useState<string | null>(null);

  usePoll(
    () => {
      if (!ws || !online || server) return;
      call<PanelInfo>(client, { t: "panel.get", workspaceId: ws.id })
        .then((i) => (setInfo(i), setErr(null)))
        .catch((e: Error) => setErr(e.message));
      // Older desktops can't list tabs without starting the browser: no detail then.
      call<{ all: WorkspaceTabs[] }>(client, { t: "browser.call", op: "tabs", workspaceId: ws.id })
        .then((v) => setTabs(v.all?.find((g) => g.workspaceId === ws.id) ?? null))
        .catch(() => {});
      call<{ docs: string[]; groups?: { id: string; docs: string[] }[] }>(client, { t: "files.call", op: "docs", workspaceId: ws.id })
        .then((d) => setDocs(d.groups ? (d.groups.find((g) => g.id === ws.id)?.docs.length ?? 0) : d.docs.length))
        .catch(() => {});
    },
    5000,
    [ws?.id, online, server],
  );

  const items = useMemo(() => (ws ? threadItems(all.panes, marks.pinned).filter((t) => inProject(t, ws)) : []), [all.panes, marks, ws]);
  // Feature `pr`: the project's threads' pull requests, open ones first.
  const prs = useMemo(() => {
    const seen = new Set<number>();
    return items
      .filter((it): it is ThreadItem & { pr: PullRequest } => !!it.pr && !seen.has(it.pr.number) && !!seen.add(it.pr.number))
      .map((it) => ({ pr: it.pr, it }))
      .sort((a, b) => Number(a.pr.state === "merged" || a.pr.state === "closed") - Number(b.pr.state === "merged" || b.pr.state === "closed") || b.pr.number - a.pr.number);
  }, [items]);
  if (!ws)
    return (
      <>
        <Hdr back="/overview" t="Project" />
        <Empty i="folder" t="Project not found" p="It was closed on your computer." />
      </>
    );

  const machineName = ws.machineName ?? state.welcome?.desktop ?? (server ? "Server" : "Your computer");
  const terms = info?.terminals ?? [];
  const running = terms.filter((t) => t.running).length;
  const shown = tabs?.tabs.find((t) => t.id === tabs.active) ?? tabs?.tabs[0];
  const tabCount = tabs?.tabs.length ?? 0;

  return (
    <>
      <Hdr
        back="/overview"
        t={ws.name}
        s={`${machineName} · ${threads(items.length)}`}
        r={
          <button className="ib" aria-label="New thread" onClick={() => go(`/start/${encodeURIComponent(ws.id)}`)}>
            <I n="plus" />
          </button>
        }
      />
      <ConnStrip client={client} />
      <div className="scroll">
        <Sec t="Tools" />
        {server ? (
          <div className="note">Browser, terminal, files and devices come from a paired desktop. Servers have none for now.</div>
        ) : (
          <div className="rows">
            <Row i="globe" l="Browser" d={shown ? `${hostOf(shown.url)} · ${tabCount === 1 ? "1 tab" : `${tabCount} tabs`}` : "Live view of the project's tabs"} disabled={!online} onClick={() => openTool(ws.id, "browser")} />
            <Row
              i="term"
              l="Terminal"
              d={terms.length ? `${terms.length === 1 ? "1 shell" : `${terms.length} shells`}${running ? ` · ${running} running` : ""}` : "The project's shell"}
              disabled={!online}
              onClick={() => openTool(ws.id, "terminal")}
            />
            <Row i="folder" l="Files" d={docs ? `${docs} open` : "Browse, read and comment"} disabled={!online} onClick={() => openTool(ws.id, "files")} />
            <Row i="smartphone" l="Devices" d="Android and iOS simulators" disabled={!online} onClick={() => openTool(ws.id, "devices")} />
          </div>
        )}
        {err && <div className="err-line">{err}</div>}
        <Sec t="Threads" n={items.length} />
        {items.length ? (
          <ThreadRows items={items} client={client} dim={!online} />
        ) : (
          <div className="rows">
            <Row i="plus" l="Start a thread" chev={false} onClick={() => go(`/start/${encodeURIComponent(ws.id)}`)} />
          </div>
        )}
        {prs.length > 0 && (
          <>
            <Sec t="Pull requests" n={prs.length} />
            <div className="rows">
              {prs.map(({ pr, it }) => {
                const look = prLook(pr);
                return (
                  <Row
                    key={pr.number}
                    i={look.icon}
                    l={`#${pr.number} ${pr.title}`}
                    d={
                      <>
                        <span className={look.tone}>{look.word}</span> · {it.title}
                      </>
                    }
                    onClick={() => go(it.path)}
                  />
                );
              })}
            </div>
          </>
        )}
        <div style={{ height: 14 }} />
      </div>
    </>
  );
}
