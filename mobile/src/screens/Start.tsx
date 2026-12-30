import { useEffect, useMemo, useRef, useState } from "react";
import type { DesktopClient } from "../client";
import { ago, firstMessages, go, haptic, useClient } from "../hooks";
import { forMachine } from "../multi";
import { activeIsServer } from "../pairing";
import type { ModelOption, Workspace } from "../protocol";
import { shownText } from "../upload";
import { AttachList, AttachSheet, useAttachments } from "../ui/Attach";
import { Chip, Composer } from "../ui/Composer";
import { I, PMark, type IconId } from "../ui/icons";
import { ConnStrip, Empty, Row, Sec, Sheet } from "../ui/kit";
import { useMarks } from "../ui/marks";
import { DESKTOP_MODES, ModeSheet, ModelSheet, modeIcon } from "../ui/ModelSheet";
import { has } from "../features";
import { useSheets } from "../ui/sheets";
import { UsageSheet } from "../ui/UsageSheet";
import { byLastUse, defaultWorkspace, projectGroups, projectUse, startEffort, startProvider } from "../ui/start";
import { threadItems } from "../ui/threadList";
import { shortWindow, usageFor, useUsage } from "../ui/usage";
import { linkState } from "./common";
import { backendOf, effortLabel, modelBackends, modelsOn } from "../ui/models";
import { SUGGESTIONS } from "./Thread";

interface Catalog {
  models: ModelOption[];
  defaultModel: string | null;
  defaultEffort: string | null;
  defaultEfforts: string[];
}
const NONE: Catalog = { models: [], defaultModel: null, defaultEffort: null, defaultEfforts: [] };

/** The Start tab: a welcome, suggestions and recent threads over a composer that starts a new thread. */
export function Start({ client, workspaceId }: { client: DesktopClient; workspaceId: string | null }) {
  const all = useClient(client);
  const marks = useMarks();
  const usage = useUsage(client).providers;
  const { sheet, open, close } = useSheets<"project" | "worktree" | "model" | "usage" | "mode" | "attach">();
  // Feature `start.worktree`: null leaves it to the project's setting.
  const [worktree, setWorktree] = useState<boolean | null>(null);
  const [mode, setMode] = useState<string | null>(null);
  const [ws, setWs] = useState<string | null>(workspaceId);
  const [provider, setProvider] = useState<string | null>(null);
  // WinferCode's model sheet: the backend whose models show.
  const [railTab, setRailTab] = useState<string | null>(null);
  const [model, setModel] = useState<string | null>(null);
  const [effort, setEffort] = useState<string | null>(null);
  const [catalogs, setCatalogs] = useState<Record<string, Catalog | "loading">>({});
  const requested = useRef(new Set<string>());
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const input = useRef<HTMLTextAreaElement>(null);
  const attach = useAttachments(setErr);

  const up = (w: Workspace) => linkState(forMachine(all, w.machine)) === "online";
  const isPrimary = (w: Workspace) => !w.machine || !!all.machines.find((m) => m.id === w.machine)?.primary;
  const chosenWs = defaultWorkspace(all.workspaces, ws, up, isPrimary);
  const machine = chosenWs?.machine;
  const state = forMachine(all, machine);
  const online = linkState(state) === "online";
  const server = state.welcome?.server ?? activeIsServer();
  const machineName = chosenWs?.machineName ?? all.machines.find((m) => m.id === machine)?.name ?? state.welcome?.desktop ?? (server ? "Server" : "Desktop");
  const chosenProvider = startProvider(state.providers, provider, state.defaultProvider);
  const providerId = chosenProvider?.id ?? null;
  const winferCode = providerId === "winfer";
  const key = providerId ? `${machine ?? ""}/${providerId}` : null;

  // The agent's models and effort defaults, once per machine and agent.
  useEffect(() => {
    if (!providerId || !key || !online || requested.current.has(key)) return;
    requested.current.add(key);
    setCatalogs((c) => ({ ...c, [key]: "loading" }));
    client
      .request({ t: "models.get", provider: providerId }, machine)
      .then((r) => {
        const entry: Catalog = r.t === "models" ? { models: r.models, defaultModel: r.defaultModel ?? null, defaultEffort: r.defaultEffort ?? null, defaultEfforts: r.defaultEfforts ?? [] } : NONE;
        setCatalogs((c) => ({ ...c, [key]: entry }));
      })
      .catch(() => {
        requested.current.delete(key);
        setCatalogs((c) => ({ ...c, [key]: NONE }));
      });
  }, [client, providerId, key, machine, online]);

  const raw = key ? catalogs[key] : undefined;
  const catalog = raw && raw !== "loading" ? raw : null;
  const models = catalog?.models ?? [];
  const modelId = model ?? catalog?.defaultModel ?? null;
  const modelEntry = modelId ? models.find((m) => m.id === modelId) ?? null : null;
  const efforts = modelEntry ? modelEntry.efforts : catalog?.defaultEfforts ?? [];
  const activeEffort = startEffort(effort, efforts, catalog?.defaultEffort ?? null);
  const defaultName = catalog?.defaultModel ? models.find((m) => m.id === catalog.defaultModel)?.name ?? catalog.defaultModel : "The agent's own default";
  // WinferCode's models by backend, as in an open thread; the thread stays WinferCode on any of them.
  const backend = winferCode && modelId ? backendOf(modelId)?.id ?? null : null;
  const backends = winferCode ? modelBackends(models) : [];
  const backendTab = railTab ?? backend ?? backends[0]?.id ?? null;
  const win = shortWindow(usageFor(usage, backend ?? providerId));
  const canWorktree = has(all, "start.worktree", null, machine);
  const canAttach = has(all, "start.files", null, machine);
  const canMode = winferCode && has(all, "mode", null, machine);
  const modeEntry = DESKTOP_MODES.find((m) => m.id === mode) ?? null;

  // Recent threads to pick up again: working or waiting on you, newest first.
  const recent = useMemo(
    () => threadItems(all.panes, marks.pinned).filter((t) => t.section === "need" || t.section === "work").sort((a, b) => b.updatedAt - a.updatedAt).slice(0, 3),
    [all.panes, marks],
  );

  async function start() {
    if (!chosenWs || !chosenProvider || busy) return;
    setBusy(true);
    setErr(null);
    haptic([8, 30, 8]);
    try {
      const first = text.trim();
      // Picked for another machine: this one would start the thread without them.
      if (attach.files.length && !canAttach) throw new Error(`${machineName} needs a newer winfer to start a thread with files. Update it, or remove them.`);
      const files = attach.files.length ? await attach.upload((m) => client.request(m), { workspaceId: chosenWs.id }, machineName) : [];
      const reply = await client.request({
        t: "pane.new",
        workspaceId: chosenWs.id,
        provider: chosenProvider.id,
        text: first || undefined,
        model: model ?? undefined,
        effort: effort && effort !== "default" && efforts.includes(effort) ? effort : undefined,
        ...(canWorktree && worktree !== null && { worktree }),
        ...(canMode && mode && { mode }),
        ...(files.length > 0 && { files }),
      });
      const id = reply.t === "ack" ? reply.paneId : undefined;
      // The thread replaces this screen in place, showing the first message right away.
      const shown = shownText(first, files);
      if (id && shown) firstMessages.set(id, shown);
      if (id) location.replace(`#/pane/${encodeURIComponent(id)}`);
      else go("/");
    } catch (e) {
      setErr((e as Error).message);
      setBusy(false);
    }
  }

  const pick = (prompt: string) => {
    setText(prompt);
    input.current?.focus();
  };
  const ready = online && !busy && !!chosenWs && !!chosenProvider;

  return (
    <>
      <div className="hdr">
        <button className="chip pj" style={{ marginLeft: 6 }} onClick={() => go("/settings/machines")} aria-label={`Machine: ${machineName}`}>
          <span className={`dot ${online ? "ok" : "bad"}`} />
          <span className="ell" style={{ maxWidth: 180 }}>{machineName}</span>
          <I n="chev" s="xs" className="cx" />
        </button>
        <span className="sp" />
        <button className="ib" aria-label="Usage & limits" onClick={() => open("usage")}>
          <I n="chart" />
        </button>
      </div>
      <ConnStrip client={client} />
      {all.workspaces.length === 0 ? (
        <div className="scroll">
          {online ? (
            <Empty i="folder" t="No projects" p={`Update ${server ? "winferd on the server" : "winfer on your computer"} to start threads from your phone.`} />
          ) : (
            <Empty i="wifioff" t={`${server ? "Server" : "Computer"} not connected`} p={`Threads start once your ${server ? "server" : "computer"} is back online.`} />
          )}
        </div>
      ) : (
        <>
          <div className="scroll" style={{ display: "flex", flexDirection: "column" }}>
            <div style={{ flex: 1 }} />
            <div style={{ padding: "0 18px 10px" }}>
              <div style={{ fontSize: 24, fontWeight: 600, letterSpacing: "-.01em", lineHeight: 1.2 }}>What should we build?</div>
              <div style={{ fontSize: 13.5, color: "var(--subtle)", marginTop: 4 }}>
                A new thread starts on <b style={{ color: "var(--muted)", fontWeight: 500 }}>{chosenWs?.name}</b>
                {chosenProvider ? ` with ${chosenProvider.name}` : ""}
                {canWorktree && worktree !== null ? (worktree ? " in its own worktree" : " on the current branch") : ""}.
              </div>
            </div>
            <div className="rows">
              {SUGGESTIONS.map((s) => (
                <Row key={s.title} i={s.icon} l={s.title} chev={false} disabled={busy} onClick={() => pick(s.prompt)} />
              ))}
            </div>
            {recent.length > 0 && (
              <>
                <Sec t="Continue" />
                <div className="rows">
                  {recent.map((t) => (
                    <Row
                      key={t.key}
                      i="msg"
                      l={t.title}
                      d={
                        t.section === "need" ? (
                          <>
                            <span className="warnc">{t.ws} · asks you</span> · {ago(t.updatedAt)}
                          </>
                        ) : (
                          `${t.ws} · working · ${ago(t.updatedAt)}`
                        )
                      }
                      onClick={() => go(t.path)}
                    />
                  ))}
                </div>
              </>
            )}
          </div>
          <Composer
            inputRef={input}
            nav
            value={text}
            onChange={setText}
            send={busy ? "off" : "send"}
            disabled={!ready}
            onSend={() => void start()}
            placeholder="Describe a task…"
            err={err}
            top={
              <div className="ctop">
                <Chip cls="pj" label={`Project: ${chosenWs?.name ?? ""}`} onClick={() => open("project")}>
                  <I n="folder" s="s" />
                  <span className="ell" style={{ maxWidth: canWorktree ? 140 : 200 }}>{chosenWs?.name ?? "Project"}</span>
                  <I n="chev" s="xs" className="cx" />
                </Chip>
                {canWorktree && (
                  <Chip label="Work in" onClick={() => open("worktree")}>
                    <I n={workIn(worktree).icon} s="s" />
                    {workIn(worktree).name}
                  </Chip>
                )}
              </div>
            }
            att={<AttachList attach={attach} busy={busy} />}
            tools={
              <>
                {canAttach && (
                  <Chip ic label="Attach" disabled={busy} onClick={() => open("attach")}>
                    <I n="plus" s="s" />
                  </Chip>
                )}
                {canMode && (
                  <Chip ic label={`Mode: ${modeEntry?.label ?? "default"}`} onClick={() => open("mode")}>
                    <I n={modeIcon(mode ?? "ask")} s="s" />
                  </Chip>
                )}
                <Chip label="Model and effort" disabled={!chosenProvider} onClick={() => open("model")}>
                  <PMark p={backend ?? providerId} px={16} />
                  <span className="ell" style={{ maxWidth: 140 }}>
                    {raw === "loading" ? "Models…" : modelEntry?.name ?? modelId ?? chosenProvider?.name ?? "Agent"}
                  </span>
                  {efforts.length > 1 && activeEffort !== "default" && <span style={{ color: "var(--subtle)" }}>{effortLabel(activeEffort)}</span>}
                </Chip>
                {busy && <span className="spin" style={{ marginLeft: 6 }} />}
              </>
            }
          />
        </>
      )}
      {attach.inputs}
      {sheet === "attach" && <AttachSheet attach={attach} onPaste={(t) => setText((d) => (d ? `${d}\n${t}` : t))} onError={setErr} onClose={close} />}
      {sheet === "usage" && <UsageSheet client={client} onClose={close} />}
      {sheet === "mode" && <ModeSheet modes={DESKTOP_MODES} current={mode ?? undefined} onPick={(m) => (setMode(m), close())} onClose={close} />}
      {sheet === "worktree" && <WorktreeSheet on={worktree} set={setWorktree} onClose={close} />}
      {sheet === "project" && (
        <ProjectSheet
          worktree={canWorktree ? { on: worktree, set: setWorktree } : null}
          client={client}
          selected={chosenWs?.id ?? null}
          onPick={(w) => {
            if (w.machine !== machine) {
              setProvider(null);
              setRailTab(null);
              setModel(null);
              setEffort(null);
            }
            setWs(w.id);
            close();
          }}
          onClose={close}
        />
      )}
      {sheet === "model" && (
        <ModelSheet
          rail={winferCode ? backends : state.providers.map((p) => ({ id: p.id, provider: p.id, label: p.name }))}
          tab={winferCode ? backendTab : providerId}
          onTab={(id) => {
            if (winferCode) return setRailTab(id);
            if (id === providerId) return;
            setProvider(id);
            setModel(null);
            setEffort(null);
          }}
          models={raw === "loading" || (online && !raw) ? null : winferCode ? modelsOn(models, backendTab) : models}
          selected={model}
          onSelect={(id) => {
            haptic(5);
            setModel(id);
            const next = id ? models.find((m) => m.id === id) : null;
            const nextEfforts = next ? next.efforts : catalog?.defaultEfforts ?? [];
            if (effort && !nextEfforts.includes(effort)) setEffort(null);
          }}
          defaultRow={defaultName}
          efforts={efforts}
          effort={activeEffort}
          onEffort={(e) => setEffort(e === "default" ? null : e)}
          account={win ? { n: 1, left: `${Math.round(win.left)}% left` } : null}
          onClose={close}
        />
      )}
    </>
  );
}

/** Where a new thread works; null leaves it to the project's setting. */
const WORK_IN: { v: boolean | null; icon: IconId; name: string; short: string; d: string }[] = [
  { v: null, icon: "gear", name: "Project default", short: "Default", d: "The project's own setting decides" },
  { v: true, icon: "wt", name: "New worktree", short: "New worktree", d: "A branch and folder of its own" },
  { v: false, icon: "branch", name: "Current branch", short: "Current branch", d: "Works on the branch checked out in the project" },
];
const workIn = (v: boolean | null) => WORK_IN.find((w) => w.v === v) ?? WORK_IN[0];

/** The composer's "Work in" chip: the same choice as the bar under the projects, on its own. */
function WorktreeSheet({ on, set, onClose }: { on: boolean | null; set: (v: boolean | null) => void; onClose: () => void }) {
  return (
    <Sheet label="Work in" title="Work in" onClose={onClose}>
      <div className="rows">
        {WORK_IN.map((w) => (
          <Row key={w.name} i={w.icon} l={w.name} d={w.d} c={w.v === on ? <I n="check" className="acc" /> : undefined} chev={false} onClick={() => (haptic(5), set(w.v), onClose())} />
        ))}
      </div>
    </Sheet>
  );
}

const RECENT = "recent";
const RECENT_MAX = 8;

/**
 * The project to start in: the ones used last across machines, or one machine's by its tab. A search
 * covers every machine. An offline machine's projects are shown but can't be picked.
 */
function ProjectSheet({ client, selected, onPick, onClose, worktree }: { client: DesktopClient; selected: string | null; onPick: (w: Workspace) => void; onClose: () => void; worktree?: { on: boolean | null; set: (v: boolean | null) => void } | null }) {
  const all = useClient(client);
  const [q, setQ] = useState("");
  const [picked, setPicked] = useState<string | null>(null);
  const here = all.welcome?.desktop ?? (activeIsServer() ? "Server" : "This computer");
  const use = useMemo(() => projectUse(all.panes), [all.panes]);
  const isUp = (w: Workspace) => linkState(forMachine(all, w.machine)) === "online";
  const groups = projectGroups(all.workspaces, "", here);
  const tabbed = groups.length > 1;
  const recent = byLastUse(all.workspaces.filter((w) => use.has(w.id) && isUp(w)), use).slice(0, RECENT_MAX);
  // Nothing used yet: the machine of the project that's chosen now.
  const first = recent.length > 0 ? RECENT : (all.workspaces.find((w) => w.id === selected)?.machine ?? groups[0]?.id);
  const tab = picked ?? first;
  const group = groups.find((g) => g.id === tab) ?? groups[0];
  const searching = q.trim() !== "";
  const mixed = tabbed && (searching || tab === RECENT);
  const found = searching ? byLastUse(projectGroups(all.workspaces, q, here).flatMap((g) => g.items), use) : [];
  const list = searching ? [...found.filter(isUp), ...found.filter((w) => !isUp(w))] : mixed ? recent : byLastUse(group?.items ?? [], use);
  const groupOff = !mixed && !!group && linkState(forMachine(all, group.id)) !== "online";
  // The chosen tab in full, also when the tabs come back after a search.
  const tabs = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const bar = tabs.current;
    const on = bar?.querySelector<HTMLElement>(".on");
    if (bar && on) bar.scrollLeft = on.offsetLeft - (bar.clientWidth - on.offsetWidth) / 2;
  }, [tab, searching]);
  const show = (id: string | undefined) => {
    haptic(5);
    setPicked(id ?? null);
  };

  return (
    <Sheet label="Project" title="Project" onClose={onClose} cls={tabbed ? "tall" : undefined}>
      {all.workspaces.length > 1 && (
        <label className="search">
          <I n="search" />
          <input value={q} onChange={(e) => setQ(e.target.value)} placeholder={tabbed ? "Search all projects and machines" : "Search projects"} enterKeyHint="search" />
        </label>
      )}
      {tabbed && !searching && (
        <div className="mtabs" ref={tabs} role="tablist" aria-label="Machine">
          {recent.length > 0 && (
            <button role="tab" aria-selected={tab === RECENT} className={`chip${tab === RECENT ? " on" : ""}`} onClick={() => show(RECENT)}>
              <I n="clock" />
              Recent
            </button>
          )}
          {groups.map((g) => {
            const s = forMachine(all, g.id);
            const off = linkState(s) !== "online";
            return (
              <button
                key={g.id ?? ""}
                role="tab"
                aria-selected={tab === g.id}
                aria-label={off ? `${g.machine}, offline` : g.machine}
                className={`chip${tab === g.id ? " on" : ""}${off ? " off" : ""}`}
                onClick={() => show(g.id)}
              >
                <I n={off ? "wifioff" : s.welcome?.server ? "server" : "laptop"} />
                <span className="ell">{g.machine}</span>
              </button>
            );
          })}
        </div>
      )}
      <div className="scroll" key={searching ? "search" : tab}>
        {searching && list.length === 0 && <div className="load">No project matches.</div>}
        {groupOff && <div className="note">{group.machine} is offline. Its projects can be picked once it's back.</div>}
        <div className="rows prows">
          {list.map((w) => {
            const off = !isUp(w);
            const u = use.get(w.id);
            const threads = !u ? "No threads" : u.n === 1 ? "1 thread" : `${u.n} threads`;
            return (
              <Row
                key={w.id}
                icon={<span className="wsav">{w.name[0]?.toUpperCase()}</span>}
                l={w.name}
                d={[mixed ? w.machineName ?? here : null, off ? "offline" : threads, !off && u ? ago(u.at) : null].filter(Boolean).join(" · ")}
                c={w.id === selected ? <I n="check" className="acc" /> : undefined}
                cls={w.id === selected ? "on" : undefined}
                chev={false}
                disabled={off}
                onClick={() => onPick(w)}
              />
            );
          })}
        </div>
      </div>
      {worktree && (
        <div className="workin">
          <div className="lab">Work in</div>
          <div className="seg2" role="radiogroup" aria-label="Work in">
            {WORK_IN.map((w) => (
              <button key={w.name} role="radio" aria-checked={worktree.on === w.v} className={worktree.on === w.v ? "on" : undefined} onClick={() => (haptic(5), worktree.set(w.v))}>
                <I n={w.icon} />
                {w.short}
              </button>
            ))}
          </div>
        </div>
      )}
    </Sheet>
  );
}
