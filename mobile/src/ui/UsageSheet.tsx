import { useState } from "react";
import type { DesktopClient } from "../client";
import { ago, go, haptic, useTick } from "../hooks";
import type { UsageAccount, UsageProvider, UsageWindow } from "../protocol";
import { I, PMark } from "./icons";
import { Row, Sheet, SheetX, Toggle } from "./kit";
import { activeAccount, limitTone, resetLabel, span, useUsage, windowName } from "./usage";

const pct = (w: UsageWindow) => Math.max(0, Math.min(100, Math.round(w.left)));
/** Numbers older than this say how old they are. */
const STALE = 10 * 60_000;

/** A limit of the account in use: what's left, large, over a bar, and when it is full again (or runs out before). */
function Limit({ w }: { w: UsageWindow }) {
  const now = Date.now();
  const left = pct(w);
  const early = w.runsOutAt && w.runsOutAt > now ? w.runsOutAt : null;
  const tone = limitTone(w.left) ?? (early ? "low" : null);
  const name = w.label.replace(/ limit$/i, "");
  return (
    <div className={`ulim${tone ? ` ${tone}` : ""}`}>
      <div className="top">
        <span className="nm">{name}</span>
        <span className="val">{tone === "bad" ? <b>Used up</b> : <><b>{left}%</b> left</>}</span>
      </div>
      <div className="mtr" role="meter" aria-valuenow={left} aria-valuemin={0} aria-valuemax={100} aria-label={`${name}: ${left}% left`}>
        <i style={{ width: `${left}%` }} />
      </div>
      {w.resetsAt && w.resetsAt > now && (
        <div className="rst">
          Resets in {span(w.resetsAt - now)} <span>· {resetLabel(w.resetsAt, now)}</span>
        </div>
      )}
      {early && tone !== "bad" && (
        <div className="early">
          <I n="alert" s="xs" /> At this pace it runs out in {span(early - now)}
        </div>
      )}
    </div>
  );
}

const Stale = ({ a }: { a: { at: number } }) => (Date.now() - a.at > STALE ? <span className="old">{ago(a.at)} ago</span> : null);

/** An account that waits its turn: its name and what's left of each limit. */
const Other = ({ a }: { a: UsageAccount }) => (
  <div className="uoth">
    <div className="who">
      <span className="ell">{a.label}</span>
      {a.machine && <span className="old">on {a.machine}</span>}
      <Stale a={a} />
    </div>
    <div className="lims">
      {a.windows.length === 0 && <span>No limits reported</span>}
      {a.windows.map((w) => {
        const tone = limitTone(w.left);
        return (
          <span key={w.kind + w.label} className={tone ?? ""}>
            {windowName(w)} <b>{tone === "bad" ? (w.resetsAt && w.resetsAt > Date.now() ? `back in ${span(w.resetsAt - Date.now())}` : "used up") : `${pct(w)}%`}</b>
          </span>
        );
      })}
    </div>
  </div>
);

/** An agent: the account in use as a card, its other accounts below. */
function Agent({ p }: { p: UsageProvider }) {
  const at = activeAccount(p.accounts);
  const main = p.accounts[at] ?? p.accounts[0];
  const others = p.accounts.filter((a) => a !== main);
  const windows = main?.windows ?? p.pooled?.windows ?? [];
  return (
    <section className="uagent">
      <div className="uah">
        <PMark p={p.id} px={18} />
        <b>{p.name}</b>
        {main && others.length > 0 && (
          <span className="cur ell">
            {at >= 0 && <span className="dot ok" />}
            {main.label}
          </span>
        )}
        {main?.machine && <span className="old">on {main.machine}</span>}
        {main && <Stale a={main} />}
      </div>
      <div className="ucard">{windows.length ? windows.map((w) => <Limit key={w.kind + w.label} w={w} />) : <div className="none">No limits reported</div>}</div>
      {others.length > 0 && (
        <>
          <div className="uot">Other accounts</div>
          {others.map((a) => (
            <Other key={a.key} a={a} />
          ))}
        </>
      )}
    </section>
  );
}

/** The "Usage & limits" sheet: per agent, what is left of the account in use and of the others. */
export function UsageSheet({ client, onClose }: { client: DesktopClient; onClose: () => void }) {
  const { providers, refresh, loading, failed, autoSwitch, setAutoSwitch } = useUsage(client);
  const [err, setErr] = useState<string | null>(null);
  useTick(30_000);
  return (
    <Sheet
      label="Usage & limits"
      onClose={onClose}
      head={
        <div className="shh">
          <b>Usage &amp; limits</b>
          <button className="ib" aria-label="Refresh" disabled={loading} onClick={() => (haptic(5), refresh())}>
            {loading ? <span className="spin" /> : <I n="refresh" />}
          </button>
          <SheetX onClose={onClose} />
        </div>
      }
    >
      <div className="scroll">
        {providers === null && !failed && (
          <div className="load">
            <span className="spin" /> Reading usage…
          </div>
        )}
        {failed && <div className="err-line">{providers?.length ? "Couldn't refresh. These are the last numbers." : "Couldn't read usage. Check that your computer is connected, then refresh."}</div>}
        {providers?.length === 0 && !failed && <div className="load">No usage yet. Sign in to an agent in winfer on your computer.</div>}
        {providers?.map((p) => <Agent key={p.id} p={p} />)}
        <div className="rows ufoot">
          {autoSwitch !== undefined && (
            <Row
              i="refresh"
              l="Auto-switch accounts"
              d="Move to the next account when one hits a limit"
              c={<Toggle label="Auto-switch accounts" on={autoSwitch} onChange={(v) => (haptic(8), setErr(null), void setAutoSwitch(v).catch((e: Error) => setErr(e.message)))} />}
            />
          )}
          {err && <div className="err-line">{err}</div>}
          <Row i="chart" l="Cost & tokens" d="What your agents used, by day and model" onClick={() => (onClose(), go("/usage"))} />
        </div>
      </div>
    </Sheet>
  );
}

/** The header button of the tabs that opens it. */
export function UsageButton({ client }: { client: DesktopClient }) {
  const [open, setOpen] = useState(false);
  return (
    <>
      <button className="ib" aria-label="Usage & limits" onClick={() => (haptic(5), setOpen(true))}>
        <I n="chart" />
      </button>
      {open && <UsageSheet client={client} onClose={() => setOpen(false)} />}
    </>
  );
}
