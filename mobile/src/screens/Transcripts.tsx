// What a computer transcribed in the background: the list with its recorder and the phone's own
// (recorder.ts), one transcript with its summary, and what can be made of it.
import { useCallback, useEffect, useRef, useState } from "react";
import type { ClientState, DesktopClient } from "../client";
import { has } from "../features";
import { go, goBack, haptic, useClient, useTick } from "../hooks";
import { forMachine } from "../multi";
import { activePairing } from "../pairing";
import type { SummaryStyle, TranscriptData, TranscriptItem, TranscriptList, TranscriptSegment } from "../protocol";
import { recorder, useRecorder, type RecorderState } from "../recorder";
import { I, Spin } from "../ui/icons";
import { ConnStrip, Empty, Hdr, Row, Sec, Seg, Sheet } from "../ui/kit";
import { STYLES, clock, joinPage, whenText } from "../ui/transcripts";
import { linkState } from "./common";
import { Markdown } from "./Markdown";
import { usePoll } from "./panelKit";

const LANG = "winfer.recordLanguage";
const PROJECT = "winfer.transcriptProject";
const readKey = (key: string) => {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
};
const writeKey = (key: string, value: string) => {
  try {
    localStorage.setItem(key, value);
  } catch {
    /* private mode */
  }
};

/** The computers that have transcripts, by the id `request` takes. */
export function transcriptMachines(state: ClientState): { id: string; name: string }[] {
  if (state.machines.length) return state.machines.filter((m) => has(state, "transcripts", null, m.id)).map((m) => ({ id: m.id, name: m.name }));
  return has(state, "transcripts") ? [{ id: onlyMachine(), name: state.welcome?.desktop ?? "Your computer" }] : [];
}
/** The id of the only computer: its pairing (the demo has none). */
export const onlyMachine = () => activePairing()?.deviceId ?? "demo";

export const transcriptsPath = (machine: string, id?: string) => `/transcripts/${encodeURIComponent(machine)}${id ? `/${encodeURIComponent(id)}` : ""}`;

type Op = { op: "list" | "get" | "start" | "stop" | "summarize" | "rename" | "delete" | "thread" } & Record<string, unknown>;
async function ask<T>(client: DesktopClient, machine: string, msg: Op): Promise<T> {
  const reply = await client.request({ t: "transcripts.call", ...msg }, machine);
  if (reply.t !== "ack") throw new Error("The computer didn't understand");
  if (!reply.ok) throw new Error(reply.error || "The computer refused");
  return (msg.op === "thread" ? reply.paneId : reply.value) as T;
}

/** Runs `load` now, when the computer says something changed, and every now and then. */
function useFresh(client: DesktopClient, load: () => void, deps: unknown[]) {
  usePoll(load, 10_000, deps);
  const ref = useRef(load);
  ref.current = load;
  useEffect(() => client.onMessage((m) => m.t === "transcripts" && ref.current()), [client]);
}

export function Transcripts({ client, machine: wanted, id }: { client: DesktopClient; machine: string | null; id?: string }) {
  const state = useClient(client);
  const machines = transcriptMachines(state);
  const machine = machines.find((m) => m.id === wanted) ?? machines[0];
  if (!machine)
    return (
      <>
        <Hdr back="/overview" t="Transcripts" />
        <ConnStrip client={client} />
        <Empty i="mic" t="No transcripts here" p={linkState(state) === "online" ? "Update winfer on your computer to use them on the phone." : "They show once your computer is back online."} />
      </>
    );
  if (id === "phone") return <PhoneRecording machine={machine} />;
  if (id) return <Transcript key={id} client={client} machine={machine} id={id} />;
  return <List key={machine.id} client={client} machine={machine} machines={machines} />;
}

// ── the list ──

function List({ client, machine, machines }: { client: DesktopClient; machine: { id: string; name: string }; machines: { id: string; name: string }[] }) {
  const state = forMachine(useClient(client), machine.id);
  const online = linkState(state) === "online";
  const rec = useRecorder();
  const [q, setQ] = useState("");
  const [data, setData] = useState<TranscriptList | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [sheet, setSheet] = useState(false);
  const newest = useRef(0);
  const load = () => {
    if (!online) return;
    const n = ++newest.current;
    ask<TranscriptList>(client, machine.id, { op: "list", query: q.trim() })
      .then((d) => n === newest.current && (setData(d), setErr(null)))
      .catch((e: Error) => n === newest.current && setErr(e.message));
  };
  useFresh(client, load, [client, machine.id, online, q]);

  const running = data?.recording ?? null;
  useTick(running || rec.active ? 1000 : 0);
  // `durationMs` is from when the list came.
  const at = useRef(0);
  useEffect(() => void (at.current = Date.now()), [data]);
  const length = (t: TranscriptItem) => clock(t.durationMs + (t.live && at.current ? Date.now() - at.current : 0));

  const drive = (op: "start" | "stop") => {
    setBusy(true);
    newest.current++;
    ask<TranscriptList>(client, machine.id, { op })
      .then((d) => (setData(d), setErr(null)))
      .catch((e: Error) => setErr(e.message))
      .finally(() => setBusy(false));
  };
  const waiting = rec.waiting;
  return (
    <>
      <Hdr back="/overview" t="Transcripts" s={machine.name} />
      <ConnStrip client={client} />
      {machines.length > 1 && <Seg value={machine.id} options={machines.map((m) => ({ v: m.id, l: m.name }))} onChange={(m) => go(transcriptsPath(m))} />}
      <div className="scroll">
        <div className="rows">
          <Row
            icon={rec.active ? <span className="recdot" /> : <I n="mic" />}
            l={rec.active ? "Recording on this phone" : "Record on this phone"}
            d={!recorder.supported ? "This browser has no speech recognition" : rec.active ? (rec.paused ? `Paused: ${rec.paused}` : "Tap to see it") : "Keep the app open while it listens"}
            v={rec.active ? clock(Date.now() - rec.active.started) : undefined}
            disabled={!recorder.supported}
            onClick={() => (rec.active ? go(transcriptsPath(rec.active.machine, "phone")) : setSheet(true))}
          />
          <Row
            icon={running ? <span className="recdot" /> : <I n="laptop" />}
            l={running ? `Recording on ${machine.name}` : `Record on ${machine.name}`}
            d={running ? (running.stopping ? "Finishing the last words…" : running.held ? `Paused: ${running.held}` : "Its microphone; it goes on without the phone") : (data?.cant ?? "Its microphone; it goes on without the phone")}
            c={
              <button className="btn sm line" disabled={!online || busy || !data || !!running?.stopping || (!running && !!data.cant)} onClick={() => (haptic(8), drive(running ? "stop" : "start"))}>
                {running ? "Stop" : "Start"}
              </button>
            }
          />
        </div>
        {(rec.error || err) && (
          <div className="err-line" role="alert" onClick={() => recorder.clearError()}>
            {rec.error ?? err}
          </div>
        )}
        {waiting.length > 0 && (
          <>
            <Sec t="Only on this phone so far" n={waiting.length} />
            <div className="rows">
              {waiting.map((r) => (
                <Row
                  key={r.key}
                  i="mic"
                  l={r.segments[0].text}
                  d={r.error ? `Not sent: ${r.error}` : "Is sent once its computer is online"}
                  c={
                    <button className="ib" aria-label="Delete this recording" onClick={() => confirm("Delete this recording? The computer doesn't have all of it.") && recorder.discard(r.key)}>
                      <I n="trash" />
                    </button>
                  }
                />
              ))}
            </div>
          </>
        )}
        <label className="search" style={{ marginTop: 12 }}>
          <I n="search" />
          <input value={q} onChange={(e) => setQ(e.target.value)} placeholder="Search what was said" enterKeyHint="search" inputMode="search" />
        </label>
        {!data && !err && online && (
          <div className="load">
            <span className="spin" /> Loading…
          </div>
        )}
        {data && data.items.length === 0 && (q ? <Empty i="search" t="Nothing matches" /> : <Empty i="msgText" t="No transcripts yet" p="Record a meeting or think aloud. Then sum it up, ask about it, or start threads from it." />)}
        <div className="rows noic">
          {data?.items.map((t) => (
            <Row
              key={t.tid}
              l={<span className="ell">{t.name}</span>}
              d={`${whenText(t.started)} · ${length(t)}${t.live ? " · recording" : t.summarized ? " · summarized" : ""}`}
              c={
                <>
                  {t.live ? <span className="recdot" /> : t.making ? <Spin /> : null}
                  <I n="right" className="chv" />
                </>
              }
              onClick={() => go(transcriptsPath(machine.id, t.tid))}
            />
          ))}
        </div>
        <div style={{ height: 14 }} />
      </div>
      {sheet && <RecordSheet machine={machine} onClose={() => setSheet(false)} />}
    </>
  );
}

function RecordSheet({ machine, onClose }: { machine: { id: string; name: string }; onClose: () => void }) {
  const langs = [...new Set([...(navigator.languages ?? [navigator.language]), "en-US", "de-DE"])];
  const [lang, setLang] = useState(() => readKey(LANG) ?? navigator.language);
  const name = (l: string) => {
    try {
      return new Intl.DisplayNames([navigator.language], { type: "language" }).of(l) ?? l;
    } catch {
      return l;
    }
  };
  return (
    <Sheet title="Record on this phone" label="Record on this phone" onClose={onClose}>
      <div className="scroll">
        <div className="note">
          The browser turns speech into text; on most phones that sends the audio to Apple or Google. The text goes to {machine.name}. Recording pauses while the phone is locked or another app is in front. If others are talking, tell them.
        </div>
        <Sec t="Language" />
        <div className="rows noic">
          {langs.map((l) => (
            <Row key={l} l={name(l)} c={l === lang ? <I n="check" /> : <span />} onClick={() => setLang(l)} />
          ))}
        </div>
      </div>
      <div className="foot">
        <button
          className="btn pri wide"
          onClick={() => {
            haptic(10);
            writeKey(LANG, lang);
            recorder.start(machine.id, lang);
            onClose();
            if (recorder.getState().active) go(transcriptsPath(machine.id, "phone"));
          }}
        >
          <I n="mic" /> Start recording
        </button>
      </div>
    </Sheet>
  );
}

// ── the phone's own recording ──

function PhoneRecording({ machine }: { machine: { id: string; name: string } }) {
  const rec = useRecorder();
  useTick(rec.active ? 1000 : 0);
  const end = useRef<HTMLDivElement>(null);
  const segments = rec.active?.segments ?? [];
  // `void`: newer browsers return a promise, which an effect mustn't.
  useEffect(() => void end.current?.scrollIntoView({ block: "end" }), [segments.length, rec.interim]);
  // Over: back to the list, where it shows up.
  const was = useRef(!!rec.active);
  useEffect(() => {
    if (was.current && !rec.active) goBack(transcriptsPath(machine.id));
    was.current = !!rec.active;
  }, [rec.active, machine.id]);
  if (!rec.active)
    return (
      <>
        <Hdr back={transcriptsPath(machine.id)} t="Recording" />
        <Empty i="mic" t="Nothing is being recorded" p={rec.error} />
      </>
    );
  return (
    <>
      <Hdr back={transcriptsPath(machine.id)} t="Recording" s={rec.stopping ? "Finishing the last words…" : rec.paused ? `Paused: ${rec.paused}` : `Listening · ${clock(Date.now() - rec.active.started)}`} />
      <div className="scroll">
        <div className="said">
          {segments.map((s, i) => (
            <Said key={i} s={s} />
          ))}
          {rec.interim && <p className="now">{rec.interim}</p>}
          {!segments.length && !rec.interim && <p className="now">Say something…</p>}
          <div ref={end} />
        </div>
      </div>
      <div className="foot">
        <button className="btn soft wide" disabled={rec.stopping} onClick={() => (haptic([6, 30, 6]), recorder.stop())}>
          <I n="stop" s="s" /> Stop
        </button>
      </div>
    </>
  );
}

/** The shape of a summary while it's being written: line widths in %, "h" a heading, "li" a bullet. */
const LINES = [[96], [89], [54], [30, "h"], [72, "li"], [84, "li"], [61, "li"], [38, "h"], [68, "li"], [77, "li"]] as const;

const Writing = ({ part }: { part?: [number, number] | null }) => (
  <div className="writing" role="status">
    <p>
      <I n="spark" />
      {part ? `Reading part ${part[0]} of ${part[1]}…` : "Writing the summary…"}
    </p>
    {LINES.map(([width, kind], row) => (
      <div key={row} className={kind} style={{ "--row": row } as React.CSSProperties} aria-hidden>
        <i style={{ width: `${width}%` }} />
      </div>
    ))}
  </div>
);

const Said = ({ s }: { s: TranscriptSegment }) => (
  <p>
    <time>{clock(s.at)}</time>
    {s.text}
  </p>
);

/** While the phone records and another screen shows: a strip that leads back. */
export function RecordingStrip({ rec }: { rec: RecorderState }) {
  useTick(rec.active ? 1000 : 0);
  if (!rec.active) return null;
  return (
    <div className="strip" role="status">
      <span className="recdot" />
      <button className="lnk" onClick={() => go(transcriptsPath(rec.active!.machine, "phone"))}>
        {rec.paused ? `Recording paused: ${rec.paused}` : `Recording ${clock(Date.now() - rec.active.started)}`}
      </button>
      <span className="sp" />
      <button className="btn sm ghost" disabled={rec.stopping} onClick={() => (haptic([6, 30, 6]), recorder.stop())}>
        Stop
      </button>
    </div>
  );
}

// ── one transcript ──

function Transcript({ client, machine, id }: { client: DesktopClient; machine: { id: string; name: string }; id: string }) {
  const state = useClient(client);
  const online = linkState(forMachine(state, machine.id)) === "online";
  const [data, setData] = useState<TranscriptData | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [tab, setTab] = useState<"summary" | "text" | null>(null);
  const [sheet, setSheet] = useState<"more" | "styles" | "name" | null>(null);
  const [asking, setAsking] = useState<string | null>(null);
  const latest = useRef<TranscriptData | null>(null);
  latest.current = data;
  const loading = useRef(false);
  const back = transcriptsPath(machine.id);

  // From the last paragraph known (it may have grown) to the end.
  const load = useCallback(async () => {
    if (!online || loading.current) return;
    loading.current = true;
    try {
      let page: TranscriptData | null = latest.current;
      let from: number | null = Math.max(0, (page?.paragraphs.length ?? 0) - 1);
      while (from !== null) {
        const next: TranscriptData = await ask<TranscriptData>(client, machine.id, { op: "get", tid: id, from });
        page = joinPage(page, next);
        from = next.next;
      }
      latest.current = page;
      setData(page);
      setErr(null);
    } catch (e) {
      setErr((e as Error).message);
    } finally {
      loading.current = false;
    }
  }, [client, machine.id, id, online]);
  useFresh(client, () => void load(), [load]);

  const run = (msg: Op) => ask(client, machine.id, msg).then(() => (setErr(null), load())).catch((e: Error) => setErr(e.message));
  const text = () => (data?.paragraphs ?? []).map((p) => `[${clock(p.at)}] ${p.text}`).join("\n");
  const copy = (what: string) => void navigator.clipboard?.writeText(what).then(() => haptic(6)).catch(() => setErr("The text couldn't be copied"));

  if (!data)
    return (
      <>
        <Hdr back={back} t="Transcript" s={machine.name} />
        <ConnStrip client={client} />
        {err ? <Empty i="alert" t="Couldn't open it" p={err} /> : online && <div className="load"><span className="spin" /> Loading…</div>}
      </>
    );
  const shown = tab ?? (data.summary || data.making ? "summary" : "text");
  const some = data.paragraphs.length > 0;
  return (
    <>
      <Hdr
        back={back}
        t={data.name}
        s={`${whenText(data.started)} · ${clock(data.durationMs)}${data.live ? " · recording" : ""}`}
        r={
          <button className="ib" aria-label="More" onClick={() => setSheet("more")}>
            <I n="more" />
          </button>
        }
      />
      <ConnStrip client={client} />
      <Seg value={shown} options={[{ v: "summary", l: "Summary" }, { v: "text", l: "Transcript" }]} onChange={setTab} />
      {err && <div className="err-line" role="alert">{err}</div>}
      <div className="scroll">
        {shown === "text" ? (
          some ? (
            <div className="said">{data.paragraphs.map((p, i) => <Said key={i} s={p} />)}</div>
          ) : (
            <Empty i="msgText" t="Nothing yet" p="What's said shows up here." />
          )
        ) : data.making ? (
          <Writing part={data.part} />
        ) : data.summary ? (
          <div className="arrived">
            {data.actions.length > 0 && (
              <>
                <Sec t="To do" n={data.actions.length} />
                <div className="rows noic">
                  {data.actions.map((a) => (
                    <Row key={a} l={a} c={<button className="btn sm line" disabled={!online} onClick={() => setAsking(a)}>Start</button>} />
                  ))}
                </div>
              </>
            )}
            <div className="summary">
              <Markdown text={data.summary.text.replace(/^(\s*[-*] )\[ \] /gm, "$1☐ ")} />
            </div>
          </div>
        ) : (
          <Empty i="spark" t={data.failed ? "No summary" : "No summary yet"} p={data.failed ?? `${machine.name} sends the text to your writing model when you ask for one.`} />
        )}
      </div>
      <div className="foot two">
        <button className={`btn ${data.summary ? "line" : "pri"}`} disabled={!online || !some || data.making} onClick={() => setSheet("styles")}>
          {data.making ? <Spin /> : <I n="spark" />} {data.making ? "Summarizing…" : data.summary ? "Summarize again" : "Summarize"}
        </button>
        <button className="btn line" disabled={!online || !some} onClick={() => setAsking("")}>
          <I n="msg" /> Ask about it
        </button>
      </div>

      {sheet === "styles" && (
        <Sheet title="Make it a" label="Kind of summary" onClose={() => setSheet(null)}>
          <div className="rows noic">
            {STYLES.map((s) => (
              <Row
                key={s.id}
                l={s.label}
                d={s.hint}
                chev={false}
                onClick={() => {
                  setSheet(null);
                  setTab("summary");
                  void run({ op: "summarize", tid: id, style: s.id satisfies SummaryStyle });
                }}
              />
            ))}
          </div>
        </Sheet>
      )}
      {sheet === "more" && (
        <Sheet title={data.name} label="Transcript actions" onClose={() => setSheet(null)}>
          <div className="rows">
            <Row i="pencil" l="Rename" disabled={!online} chev={false} onClick={() => setSheet("name")} />
            {data.summary && <Row i="copy" l="Copy summary" chev={false} onClick={() => (copy(data.summary!.text), setSheet(null))} />}
            <Row i="copy" l="Copy transcript" disabled={!some} chev={false} onClick={() => (copy(text()), setSheet(null))} />
            {typeof navigator.share === "function" && (
              <Row i="ext" l="Share" disabled={!some} chev={false} onClick={() => (setSheet(null), void navigator.share({ title: data.name, text: data.summary?.text ?? text() }).catch(() => {}))} />
            )}
            <Row
              i="trash"
              l="Delete"
              cls="dang"
              disabled={!online || data.live}
              chev={false}
              onClick={() => {
                if (!confirm(`Delete “${data.name}”? Its text and summary are removed from ${machine.name}.`)) return;
                ask(client, machine.id, { op: "delete", tid: id })
                  .then(() => goBack(back))
                  .catch((e: Error) => (setSheet(null), setErr(e.message)));
              }}
            />
          </div>
        </Sheet>
      )}
      {sheet === "name" && (
        <NameSheet
          name={data.name}
          onClose={() => setSheet(null)}
          onSave={(title) => {
            setSheet(null);
            void run({ op: "rename", tid: id, title });
          }}
        />
      )}
      {asking !== null && <AskSheet client={client} machine={machine} id={id} preset={asking} onClose={() => setAsking(null)} />}
    </>
  );
}

function NameSheet({ name, onSave, onClose }: { name: string; onSave: (name: string) => void; onClose: () => void }) {
  const [v, setV] = useState(name);
  return (
    <Sheet title="Rename" label="Rename" onClose={onClose}>
      <form
        className="foot"
        onSubmit={(e) => {
          e.preventDefault();
          onSave(v.trim());
        }}
      >
        <label className="field txt">
          <input autoFocus value={v} maxLength={80} onChange={(e) => setV(e.target.value)} aria-label="Name" style={{ flex: 1, minWidth: 0 }} />
        </label>
        <button className="btn pri wide" type="submit" disabled={!v.trim()}>
          Save
        </button>
      </form>
    </Sheet>
  );
}

/** An agent gets the transcript's file and a question (or one of its to-dos) in a project. */
function AskSheet({ client, machine, id, preset, onClose }: { client: DesktopClient; machine: { id: string; name: string }; id: string; preset: string; onClose: () => void }) {
  const state = useClient(client);
  const projects = state.workspaces.filter((w) => !w.machine || w.machine === machine.id);
  const [text, setText] = useState(preset);
  const [project, setProject] = useState(() => projects.find((w) => w.id === readKey(PROJECT))?.id ?? projects.find((w) => w.active)?.id ?? projects[0]?.id);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const start = () => {
    if (!project) return;
    setBusy(true);
    writeKey(PROJECT, project);
    ask<string | undefined>(client, machine.id, { op: "thread", tid: id, workspaceId: project, text: text.trim() })
      .then((pane) => (onClose(), pane && go(`/pane/${encodeURIComponent(pane)}`)))
      .catch((e: Error) => (setErr(e.message), setBusy(false)));
  };
  return (
    <Sheet title={preset ? "Start a thread" : "Ask about it"} label="Start a thread" onClose={onClose}>
      <div className="foot" style={{ paddingBottom: 4 }}>
        <label className="field txt">
          <textarea autoFocus={!preset} rows={3} value={text} onChange={(e) => setText(e.target.value)} placeholder="What do you want to know, or have done?" aria-label="What should the agent do?" />
        </label>
      </div>
      <Sec t="In project" />
      <div className="scroll">
        <div className="rows noic">
          {projects.map((w) => (
            <Row key={w.id} l={w.name} c={w.id === project ? <I n="check" /> : <span />} onClick={() => setProject(w.id)} />
          ))}
        </div>
        {!projects.length && <div className="note">Open a project on {machine.name} first.</div>}
      </div>
      {err && <div className="err-line" role="alert">{err}</div>}
      <div className="foot">
        <button className="btn pri wide" disabled={busy || !text.trim() || !project} onClick={start}>
          {busy ? <Spin /> : <I n="up" />} Start
        </button>
      </div>
    </Sheet>
  );
}
