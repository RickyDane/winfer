import { useEffect, useRef, useState, useSyncExternalStore, type ReactNode } from "react";
import { createPortal } from "react-dom";
import type { DesktopClient } from "../client";
import { TAB_PATH, go, goBack, haptic, useClient, useTick, type Tab } from "../hooks";
import { connStrips } from "./conn";
import { I, type IconId } from "./icons";
import { dragCloses } from "./sheets";
import { threadItems } from "./threadList";

/** Screen header: back, title + subtitle, right-side buttons (`.hdr`). */
export function Hdr({ back, t, s, r, center, line, onBack }: { back?: string; t: ReactNode; s?: ReactNode; r?: ReactNode; center?: boolean; line?: boolean; onBack?: () => void }) {
  return (
    <div className={`hdr${center ? " c" : ""}${line ? " line" : ""}`}>
      {back !== undefined || onBack ? (
        <button className="ib fg" aria-label="Back" onClick={() => (haptic(5), onBack ? onBack() : goBack(back!))}>
          <I n="back" />
        </button>
      ) : (
        <span style={{ width: 10 }} />
      )}
      <div className="ttl">
        <b>{t}</b>
        {s && <small>{s}</small>}
      </div>
      {r}
    </div>
  );
}

/** Large title (`.lt`) for the tab roots. */
export const LT = ({ t, r }: { t: string; r?: ReactNode }) => (
  <div className="lt">
    <h1>{t}</h1>
    {r}
  </div>
);

/** Section label with an optional count (`.sec`). */
export const Sec = ({ t, n, need, r }: { t: ReactNode; n?: ReactNode; need?: boolean; r?: ReactNode }) => (
  <div className={`sec${need ? " need" : ""}`}>
    {t}
    {n !== undefined && <span className="n">{n}</span>}
    {r}
  </div>
);

/** A section header that opens and closes what's below it. */
export const FoldSec = ({ t, n, need, open, onToggle }: { t: ReactNode; n?: ReactNode; need?: boolean; open: boolean; onToggle: () => void }) => (
  <button className={`sec fold${need ? " need" : ""}`} aria-expanded={open} onClick={() => (haptic(5), onToggle())}>
    {t}
    <span className="n">{n}</span>
    <I n={open ? "chev" : "right"} />
  </button>
);

/** A list row (`.row`): icon, label + detail, value, a control or a chevron when it leads somewhere. */
export function Row({
  i, icon, l, d, v, c, onClick, chev, cls, disabled, label,
}: {
  i?: IconId; icon?: ReactNode; l: ReactNode; d?: ReactNode; v?: ReactNode; c?: ReactNode; onClick?: () => void; chev?: boolean; cls?: string; disabled?: boolean; label?: string;
}) {
  const body = (
    <>
      {icon ?? (i && <I n={i} />)}
      <div className="tx">
        <div className="l">{l}</div>
        {d && <div className="d">{d}</div>}
      </div>
      {v !== undefined && <span className="v">{v}</span>}
      {c}
      {(chev ?? (!!onClick && !c)) && <I n="right" className="chv" />}
    </>
  );
  const className = `row${cls ? ` ${cls}` : ""}${disabled ? " dis" : ""}`;
  if (!onClick) return <div className={className}>{body}</div>;
  return (
    <button className={className} disabled={disabled} aria-label={label} onClick={() => (haptic(5), onClick())}>
      {body}
    </button>
  );
}

/** On/off switch (`.toggle`). */
export const Toggle = ({ on, onChange, disabled, label }: { on: boolean; onChange?: (v: boolean) => void; disabled?: boolean; label: string }) => (
  <button
    className={`toggle${on ? "" : " off"}`}
    role="switch"
    aria-checked={on}
    aria-label={label}
    disabled={disabled || !onChange}
    onClick={(e) => {
      e.stopPropagation();
      haptic(6);
      onChange?.(!on);
    }}
  />
);

/** Segmented control (`.seg2`, or the small `.segc`). */
export function Seg<T extends string>({ value, options, onChange, small }: { value: T; options: { v: T; l: ReactNode }[]; onChange: (v: T) => void; small?: boolean }) {
  return (
    <div className={small ? "segc" : "seg2"} role="tablist">
      {options.map((o) => (
        <button key={o.v} role="tab" aria-selected={o.v === value} className={o.v === value ? "on" : ""} onClick={() => (haptic(5), onChange(o.v))}>
          {o.l}
        </button>
      ))}
    </div>
  );
}

/** Centered empty / full-screen state (`.empty`). */
export const Empty = ({ i, mark, t, p, children }: { i?: IconId; mark?: ReactNode; t: ReactNode; p?: ReactNode; children?: ReactNode }) => (
  <div className="empty">
    {mark ?? (i && <I n={i} />)}
    <h2>{t}</h2>
    {p && <p>{p}</p>}
    {children}
  </div>
);

const NAV: { tab: Tab; label: string; i: IconId }[] = [
  { tab: "start", label: "Start", i: "plus" },
  { tab: "home", label: "Home", i: "home" },
  { tab: "threads", label: "Threads", i: "msg" },
  { tab: "overview", label: "Overview", i: "grid" },
  { tab: "settings", label: "Settings", i: "gear" },
];

/** Bottom tabs: Start · Home · Threads · Overview · Settings; Threads, in the middle, stands out. Home and Threads carry how many of theirs need you. */
export function Nav({ client, active }: { client: DesktopClient; active: Tab }) {
  const state = useClient(client);
  const asking = threadItems(state.panes).filter((it) => it.section === "need");
  const homes = asking.filter((it) => it.home).length;
  const need: Partial<Record<Tab, number>> = { home: homes, threads: asking.length - homes };
  return (
    <nav className="nav" aria-label="Main">
      {NAV.map((n) => (
        <button
          key={n.tab}
          className={`${n.tab === "threads" ? "main" : ""}${n.tab === active ? " on" : ""}`}
          aria-current={n.tab === active ? "page" : undefined}
          onClick={() => {
            if (n.tab === active) {
              const el = document.querySelector(".view .scroll");
              // A chat's start is its latest message.
              return el?.scrollTo({ top: el.hasAttribute("data-bottom") ? el.scrollHeight : 0, behavior: "smooth" });
            }
            haptic(6);
            go(TAB_PATH[n.tab]);
          }}
        >
          {n.tab === "threads" ? (
            <span className="pill">
              <I n={n.i} />
            </span>
          ) : (
            <I n={n.i} px={23} />
          )}
          {n.label}
          {!!need[n.tab] && <span className="nb">{need[n.tab]}</span>}
        </button>
      ))}
    </nav>
  );
}

const subscribeNet = (fn: () => void) => {
  addEventListener("online", fn);
  addEventListener("offline", fn);
  return () => {
    removeEventListener("online", fn);
    removeEventListener("offline", fn);
  };
};
export const useNetworkUp = () => useSyncExternalStore(subscribeNet, () => navigator.onLine !== false);

/** The connection strip(s): offline, relay unreachable, a machine away. Nothing when all is well. */
export function ConnStrip({ client, onMachine }: { client: DesktopClient; onMachine?: (id: string) => void }) {
  const state = useClient(client);
  const up = useNetworkUp();
  const strips = connStrips(state, up);
  useTick(strips.some((s) => s.retry) && state.retryAt ? 1000 : 0);
  return (
    <>
      {strips.map((s) => (
        <div key={s.key} className={`strip${s.tone ? ` ${s.tone}` : ""}`} role="status">
          <I n={s.icon} />
          <span>
            <b>{s.b}</b>
            {s.text.startsWith(" ") || s.text.startsWith(":") ? s.text : ` ${s.text}`}
          </span>
          <span className="sp" />
          {s.spin && <span className="spin" />}
          {s.retry && (
            <button className="btn sm ghost" onClick={() => (haptic(6), client.reconnect())}>
              Retry
            </button>
          )}
          {s.machine && onMachine && !s.retry && (
            <button className="ib" style={{ width: 28, height: 28 }} aria-label={`${s.b} details`} onClick={() => onMachine(s.machine!)}>
              <I n="right" s="xs" />
            </button>
          )}
        </div>
      ))}
    </>
  );
}

/**
 * A bottom sheet (`.sheet`) over a scrim: grab handle, header with title and close, content. Drag the
 * header down, tap the scrim or press Escape to close.
 */
export function Sheet({ title, sub, right, onClose, children, label, head, cls }: { cls?: string; title?: ReactNode; sub?: ReactNode; right?: ReactNode; onClose: () => void; children: ReactNode; label: string; head?: ReactNode }) {
  const [closing, setClosing] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  const drag = useRef<{ y: number; t: number; dy: number } | null>(null);
  const close = () => {
    if (closing) return;
    setClosing(true);
    setTimeout(onClose, 190);
  };
  useEffect(() => {
    const k = (e: KeyboardEvent) => e.key === "Escape" && close();
    addEventListener("keydown", k);
    return () => removeEventListener("keydown", k);
  });
  const start = (e: React.PointerEvent) => {
    if ((e.target as HTMLElement).closest("button,input")) return;
    drag.current = { y: e.clientY, t: performance.now(), dy: 0 };
    (e.currentTarget as HTMLElement).setPointerCapture?.(e.pointerId);
  };
  const move = (e: React.PointerEvent) => {
    const d = drag.current;
    if (!d || !ref.current) return;
    d.dy = Math.max(0, e.clientY - d.y);
    ref.current.style.transition = "none";
    ref.current.style.transform = `translateY(${d.dy}px)`;
  };
  const end = () => {
    const d = drag.current;
    drag.current = null;
    if (!d || !ref.current) return;
    ref.current.style.transition = "";
    if (dragCloses(d.dy, performance.now() - d.t, ref.current.offsetHeight)) close();
    else ref.current.style.transform = "";
  };
  return createPortal(
    <>
      <div className={`scrim${closing ? " closing" : ""}`} onClick={close} />
      <div className={`sheet${cls ? ` ${cls}` : ""}${closing ? " closing" : ""}`} ref={ref} role="dialog" aria-label={label}>
        <div onPointerDown={start} onPointerMove={move} onPointerUp={end} onPointerCancel={end} style={{ touchAction: "none" }}>
          <span className="grab" style={{ display: "block" }} />
          {head ?? (
            <div className="shh">
              <b>{title}</b>
              {sub && <small>{sub}</small>}
              {right}
              <button className="ib" aria-label="Close" onClick={close}>
                <I n="x" />
              </button>
            </div>
          )}
        </div>
        {children}
      </div>
    </>,
    document.querySelector(".app") ?? document.body,
  );
}

/** Close button for custom sheet heads. */
export const SheetX = ({ onClose }: { onClose: () => void }) => (
  <button className="ib" aria-label="Close" onClick={onClose}>
    <I n="x" />
  </button>
);
