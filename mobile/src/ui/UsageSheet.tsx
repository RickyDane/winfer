import { useState } from "react";
import type { DesktopClient } from "../client";
import { go, haptic } from "../hooks";
import type { UsageWindow } from "../protocol";
import { PMark } from "./icons";
import { Row, Sheet, SheetX, Toggle } from "./kit";
import { activeAccount, limitTone, resetLabel, useUsage, windowName } from "./usage";

/** One limit: its name, a bar of what's left, the percent left and when it resets. */
function Lim({ w }: { w: UsageWindow }) {
  const left = Math.max(0, Math.min(100, Math.round(w.left)));
  const tone = limitTone(w.left);
  return (
    <div className={`lim${tone ? ` ${tone}` : ""}`}>
      <span className="lb">{windowName(w)}</span>
      <div className="ubar" role="meter" aria-valuenow={left} aria-valuemin={0} aria-valuemax={100} aria-label={`${windowName(w)}: ${left}% left`}>
        <i style={{ width: `${left}%` }} />
      </div>
      <span className="lv">{tone === "bad" ? "Limit" : `${left}% left`}</span>
      <span className="lr">{resetLabel(w.resetsAt)}</span>
    </div>
  );
}

/** The usage sheet: each agent's accounts, numbered, with bars of what's left of each limit. */
export function UsageSheet({ client, onClose }: { client: DesktopClient; onClose: () => void }) {
  const { providers, autoSwitch, setAutoSwitch } = useUsage(client);
  const [err, setErr] = useState<string | null>(null);
  return (
    <Sheet
      label="Usage"
      onClose={onClose}
      head={
        <div className="shh">
          <b>Usage</b>
          <button className="btn sm ghost" onClick={() => (onClose(), go("/usage"))}>
            Cost &amp; tokens
          </button>
          <SheetX onClose={onClose} />
        </div>
      }
    >
      <div className="scroll">
        {providers === null && (
          <div className="load">
            <span className="spin" /> Reading usage…
          </div>
        )}
        {providers?.length === 0 && <div className="load">No usage yet. Sign in to an agent in winfer on your computer.</div>}
        {providers?.map((p) => (
          <div key={p.id} className="uprov">
            <div className="uph">
              <PMark p={p.id} px={16} />
              <b>{p.name}</b>
              <small>{p.accounts.length === 1 ? "1 account" : `${p.accounts.length} accounts`}</small>
            </div>
            {p.accounts.map((a, i) => (
              <div key={a.key} className={`acct${i === activeAccount(p.accounts) ? " on" : ""}`} aria-current={i === activeAccount(p.accounts) ? "true" : undefined}>
                <span className="anum">{i + 1}</span>
                <div className="ab">
                  {a.windows.length ? a.windows.map((w) => <Lim key={w.kind + w.label} w={w} />) : <span className="amail">No limits reported</span>}
                  <div className="amail">{a.label}</div>
                </div>
              </div>
            ))}
          </div>
        ))}
        {autoSwitch !== undefined && (
          <div className="rows" style={{ borderTop: "1px solid var(--line)" }}>
            <Row
              i="refresh"
              l="Auto-switch accounts"
              d="Move to the next account when one hits a limit"
              c={<Toggle label="Auto-switch accounts" on={autoSwitch} onChange={(v) => (haptic(8), setErr(null), void setAutoSwitch(v).catch((e: Error) => setErr(e.message)))} />}
            />
          </div>
        )}
        {err && <div className="err-line">{err}</div>}
        <div style={{ height: 8 }} />
      </div>
    </Sheet>
  );
}
