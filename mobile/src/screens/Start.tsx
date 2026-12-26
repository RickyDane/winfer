import { useEffect, useMemo, useRef, useState } from "react";
import type { DesktopClient } from "../client";
import { ago, firstMessages, go, haptic, useClient } from "../hooks";
import { forMachine } from "../multi";
import { activeIsServer } from "../pairing";
import type { ModelOption, Workspace } from "../protocol";
import { shownText } from "../upload";
import { AttachList, AttachSheet, useAttachments } from "../ui/Attach";
import { Chip, Composer } from "../ui/Composer";
import { I, PMark } from "../ui/icons";
import { ConnStrip, Empty, Row, Sec, Sheet } from "../ui/kit";
import { useMarks } from "../ui/marks";
import { DESKTOP_MODES, ModeSheet, ModelSheet, modeIcon } from "../ui/ModelSheet";
import { has } from "../features";
import { useSheets } from "../ui/sheets";
import { UsageSheet } from "../ui/UsageSheet";
import { defaultWorkspace, projectGroups, startEffort, startProvider } from "../ui/start";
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
  const { sheet, open, close } = useSheets<"project" | "model" | "usage" | "mode" | "attach">();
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
    () => threadItems(all.panes, marks.read, marks.pinned).filter((t) => t.section === "need" || t.section === "work").sort((a, b) => b.updatedAt - a.updatedAt).slice(0, 3),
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
        <button className="ib" aria-label="Usage" onClick={() => open("usage")}>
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
                  <Chip label="Work in" onClick={() => open("project")}>
                    <I n={worktree === false ? "branch" : "wt"} s="s" />
                    {worktree === null ? "Project default" : worktree ? "New worktree" : "Current branch"}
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

/** Projects by machine; an offline machine's are shown but can't be picked. */
function ProjectSheet({ client, selected, onPick, onClose, worktree }: { client: DesktopClient; selected: string | null; onPick: (w: Workspace) => void; onClose: () => void; worktree?: { on: boolean | null; set: (v: boolean | null) => void } | null }) {
  const all = useClient(client);
  const [q, setQ] = useState("");
  const here = all.welcome?.desktop ?? (activeIsServer() ? "Server" : "This computer");
  const groups = projectGroups(all.workspaces, q, here);
  return (
    <Sheet label="Project" title="Project" onClose={onClose}>
      {all.workspaces.length > 1 && (
        <label className="search">
          <I n="search" />
          <input value={q} onChange={(e) => setQ(e.target.value)} placeholder="Search projects" enterKeyHint="search" />
        </label>
      )}
      <div className="scroll">
        {groups.length === 0 && <div className="load">No project matches.</div>}
        {groups.map((g) => {
          const s = forMachine(all, g.id);
          const off = linkState(s) !== "online";
          return (
            <div key={g.machine}>
              <Sec t={off ? `${g.machine} · offline` : g.machine} />
              <div className="rows">
                {g.items.map((w) => {
                  const n = s.panes.filter((p) => p.workspaceId === w.id && !p.archived).length;
                  return (
                    <Row
                      key={w.id}
                      icon={<span className="wsav" style={{ width: 22, height: 22, fontSize: 11, borderRadius: 7 }}>{w.name[0]?.toUpperCase()}</span>}
                      l={w.name}
                      d={off ? "Starts once it's back online" : [n === 0 ? "No threads" : n === 1 ? "1 thread" : `${n} threads`, w.active && !s.welcome?.server ? "open" : null].filter(Boolean).join(" · ")}
                      c={w.id === selected ? <I n="check" className="acc" /> : undefined}
                      chev={false}
                      disabled={off}
                      onClick={() => onPick(w)}
                    />
                  );
                })}
              </div>
            </div>
          );
        })}
        {worktree && (
          <>
            <Sec t="Work in" />
            <div className="seg2" role="radiogroup" aria-label="Work in">
              {([true, false] as const).map((v) => (
                <button key={String(v)} role="radio" aria-checked={worktree.on === v} className={worktree.on === v ? "on" : undefined} onClick={() => (haptic(5), worktree.set(worktree.on === v ? null : v))}>
                  {v ? "New worktree" : "Current branch"}
                </button>
              ))}
            </div>
            <div className="note" style={{ padding: "0 18px" }}>
              {worktree.on === null ? "Neither picked: the project's own setting decides." : worktree.on ? "The thread gets a branch and folder of its own." : "The thread works on the branch checked out in the project."}
            </div>
          </>
        )}
        <div style={{ height: 6 }} />
      </div>
    </Sheet>
  );
}
