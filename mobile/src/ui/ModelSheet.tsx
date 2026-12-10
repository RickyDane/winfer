import { useState, type ReactNode } from "react";
import { haptic } from "../hooks";
import type { ModeOption, ModelOption } from "../protocol";
import { effortLabel } from "./models";
import { ESig, I, PMark, type IconId } from "./icons";
import { Row, Sheet, Toggle } from "./kit";

/** Bars an effort level fills (of five). */
export const EFFORT_BARS: Record<string, number> = { default: 0, none: 0, minimal: 1, low: 2, medium: 3, high: 4, xhigh: 5, max: 5, ultra: 5 };
export const effortBars = (e: string) => EFFORT_BARS[e] ?? 3;

export interface RailTab {
  id: string;
  /** A provider mark, or an icon (favourites). */
  provider?: string;
  icon?: IconId;
  label: string;
}

/**
 * The model sheet: a rail of agents (or backends) on the left, their models, then the reasoning
 * effort as bars under it. The header shows which account answers and how much of its limit is left.
 */
export function ModelSheet({
  rail, tab, onTab, models, selected, onSelect, defaultRow, efforts, effort, onEffort, account, busy, err, onClose, note, ultracode,
}: {
  rail: RailTab[];
  tab: string | null;
  onTab: (id: string) => void;
  /** null while loading. */
  models: ModelOption[] | null;
  selected: string | null;
  onSelect: (id: string | null) => void;
  /** A "Default" row first (new threads): its detail names what the default is. */
  defaultRow?: string;
  efforts: string[];
  effort: string;
  onEffort: (e: string) => void;
  account?: { n: number; left: string } | null;
  busy?: boolean;
  err?: string | null;
  onClose: () => void;
  note?: ReactNode;
  /** Feature `ultracode`: the switch under the efforts, when the model takes it. */
  ultracode?: { on: boolean; onChange: (on: boolean) => void } | null;
}) {
  const [q, setQ] = useState("");
  const shown = (models ?? []).filter((m) => !q || `${m.name} ${m.id} ${m.detail ?? ""}`.toLowerCase().includes(q.toLowerCase()));
  return (
    <Sheet
      label="Model"
      title="Model"
      right={
        account ? (
          <>
            <span className="anum">{account.n}</span>
            <small>{account.left}</small>
          </>
        ) : undefined
      }
      onClose={onClose}
    >
      <div className="msh">
        {rail.length > 1 && (
          <div className="mrail" role="tablist">
            {rail.map((r) => (
              <button key={r.id} role="tab" aria-label={r.label} aria-selected={tab === r.id} className={tab === r.id ? "on" : ""} onClick={() => (haptic(5), onTab(r.id))}>
                {r.provider ? <PMark p={r.provider} px={20} /> : <I n={r.icon ?? "star"} px={20} />}
              </button>
            ))}
          </div>
        )}
        <div className="mlist scroll">
          {(models?.length ?? 0) > 8 && (
            <label className="search" style={{ margin: "6px 10px" }}>
              <I n="search" />
              <input value={q} onChange={(e) => setQ(e.target.value)} placeholder="Search models" enterKeyHint="search" />
            </label>
          )}
          {models === null && (
            <div className="load">
              <span className="spin" /> Loading models…
            </div>
          )}
          {models !== null && defaultRow !== undefined && !q && (
            <button className={`mr${selected === null ? " sel" : ""}`} disabled={busy} onClick={() => onSelect(null)}>
              <div className="tx">
                <b>Default</b>
                <small>{defaultRow}</small>
              </div>
              <I n="check" s="s" className="ck" />
            </button>
          )}
          {models !== null && shown.length === 0 && <div className="load">{models.length ? "No model matches." : "No models to pick from."}</div>}
          {shown.map((m) => (
            <button key={m.id} className={`mr${m.id === selected ? " sel" : ""}`} disabled={busy} onClick={() => onSelect(m.id)}>
              <div className="tx">
                <b>{m.name}</b>
                {m.detail && <small>{m.detail}</small>}
              </div>
              <I n="check" s="s" className="ck" />
            </button>
          ))}
        </div>
      </div>
      {efforts.length > 1 && (
        <>
          <div className="effh">
            Effort<span className="sp" />
            <span style={{ fontWeight: 400 }}>{effortLabel(effort)}</span>
          </div>
          <div className="eff6" style={{ gridTemplateColumns: `repeat(${efforts.length},1fr)` }}>
            {efforts.map((e) => (
              <button key={e} className={`eb${e === effort ? " on" : ""}`} disabled={busy} onClick={() => (haptic(5), onEffort(e))}>
                {e === "default" ? <I n="spark" s="s" px={14} /> : <ESig n={effortBars(e)} />}
                <span>{effortLabel(e)}</span>
              </button>
            ))}
          </div>
        </>
      )}
      {ultracode && (
        <div className={`ultra${ultracode.on ? " on" : ""}`} role="button" aria-disabled={busy} onClick={() => !busy && (haptic(8), ultracode.onChange(!ultracode.on))}>
          <I n="spark" />
          <div className="tx">
            <b>Ultracode</b>
            <small>Plan, implement, then review with a second model</small>
          </div>
          <Toggle label="Ultracode" on={ultracode.on} disabled={busy} />
        </div>
      )}
      {err && <div className="err-line">{err}</div>}
      {note && <div className="note">{note}</div>}
      <div style={{ height: 8 }} />
    </Sheet>
  );
}

/** Permission modes as the mockup draws them; the desktop's mode name picks one. */
export const MODES: { id: "m-ask" | "m-edit" | "m-plan" | "m-yolo"; label: string; d: string }[] = [
  { id: "m-ask", label: "Ask", d: "Asks before every edit and command" },
  { id: "m-edit", label: "Edit", d: "Edits files, asks before commands" },
  { id: "m-plan", label: "Plan", d: "Writes a plan first, then waits for you" },
  { id: "m-yolo", label: "Autopilot", d: "Works without asking; you can still stop it" },
];
export function modeOf(mode: string | undefined, yolo?: boolean): (typeof MODES)[number] {
  const m = (mode ?? "").toLowerCase();
  // "Auto-edit" edits without asking but still asks before commands.
  if (!yolo && /auto-?edit|accept/.test(m)) return MODES[1];
  if (yolo || /yolo|auto|bypass|full/.test(m)) return MODES[3];
  if (/plan/.test(m)) return MODES[2];
  if (/edit|accept/.test(m)) return MODES[1];
  return MODES[0];
}

/** The desktop's WinferCode modes (`Mode::ALL`), for a thread started from the phone (feature `mode`). */
export const DESKTOP_MODES: ModeOption[] = [
  { id: "ask", label: "Ask", hint: "Ask before edits, commands and network" },
  { id: "auto-edit", label: "Auto-edit", hint: "File edits go through; commands still ask" },
  { id: "plan", label: "Plan", hint: "Read-only: plan without changing anything" },
  { id: "yolo-plan", label: "Yolo plan", hint: "Plan; tools run without approval" },
  { id: "yolo", label: "Yolo", hint: "Nothing asks" },
];

/** The mockup's icon for one of the desktop's modes (`ask`, `auto-edit`, `plan`, `yolo-plan`, `yolo`). */
export const modeIcon = (id: string) => modeOf(id.replace("auto-edit", "edit"), /^yolo$/.test(id)).id;

/**
 * The thread's permission mode. With feature `mode` (`modes`, `onPick`) the desktop's modes are
 * picked here; older desktops only show it, and the sheet says where to change it.
 */
export function ModeSheet({ mode, yolo, modes, current, onPick, busy, err, onClose }: { mode?: string; yolo?: boolean; modes?: ModeOption[] | null; current?: string; onPick?: (id: string) => void; busy?: boolean; err?: string | null; onClose: () => void }) {
  if (modes?.length && onPick)
    return (
      <Sheet label="Mode" title="Mode" onClose={onClose}>
        <div className="rows">
          {modes.map((m) => (
            <Row key={m.id} i={modeIcon(m.id)} l={m.label} d={m.hint} chev={false} disabled={busy} c={m.id === current ? <I n="check" className="acc" /> : undefined} onClick={() => m.id !== current && (haptic(6), onPick(m.id))} />
          ))}
        </div>
        {err && <div className="err-line">{err}</div>}
        <div style={{ height: 8 }} />
      </Sheet>
    );
  const cur = modeOf(mode, yolo);
  return (
    <Sheet label="Mode" title="Mode" onClose={onClose}>
      <div className="rows">
        {MODES.map((m) => (
          <Row key={m.id} i={m.id} l={m.label} d={m.d} c={m.id === cur.id ? <I n="check" className="acc" /> : undefined} cls={m.id === cur.id ? "" : "dis"} />
        ))}
      </div>
      <div className="note">{mode ? `This thread runs in ${mode} mode. ` : ""}Change the mode in winfer on your computer.</div>
      <div style={{ height: 8 }} />
    </Sheet>
  );
}
