import { AlertTriangle, ChevronDown, ChevronRight, Gauge, RefreshCw, RotateCcw } from "lucide-react";
import { Fragment, useEffect, useId, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { cn } from "@/lib/cn";
import { ProviderIcon } from "@/features/providers/ProviderIcon";
import { PROVIDER_COLORS } from "@/features/providers/providers";
import { providerName, useWorkspaces } from "@/stores/workspaces";
import { setUsageTab, type ChartKind, type UsageTab } from "./controls";
import { accountLabel, useAccounts } from "@/features/accounts/accounts";
import { contextBreakdown, contextColor, duration, isSnapshotStale, isSnapshotUnusable, leftNow, levelColor, listCodexResets, redeemCodexReset, pooled, pooledRunsOutAt, pooledSamples, poolMembers, refreshUsage, resetOutcomeText, resetWhen, runsOutAt, tightest, tokens, useUsage, when, type ContextPart, type PoolMember, type ResetCredit, type Snapshot, type UsageWindow } from "./usage";
import { PART_COLORS } from "./contextParts";
import { UsageSummary } from "./UsageHistory";

/** Ring that drains as a limit is used up; `left` is the percent remaining. */
export function LimitRing({ left, size = 22, className, children }: { left: number; size?: number; className?: string; children?: React.ReactNode }) {
  const stroke = Math.max(2, size / 9);
  const r = (size - stroke) / 2;
  const circumference = 2 * Math.PI * r;
  return (
    <span className={cn("relative inline-flex shrink-0 items-center justify-center", className)} style={{ width: size, height: size }}>
      <svg width={size} height={size} className="absolute inset-0 -rotate-90">
        <circle cx={size / 2} cy={size / 2} r={r} fill="none" stroke="var(--color-border-strong)" strokeWidth={stroke} />
        <circle
          cx={size / 2}
          cy={size / 2}
          r={r}
          fill="none"
          stroke={levelColor(left)}
          strokeWidth={stroke}
          strokeLinecap="round"
          strokeDasharray={circumference}
          strokeDashoffset={circumference * (1 - left / 100)}
          className="transition-[stroke-dashoffset,stroke] duration-700 ease-out"
        />
      </svg>
      {children}
    </span>
  );
}

/** Ring that drains as the limit is used up, with the provider's icon inside. */
export function UsageRing({ provider, size = 22, className }: { provider: string; size?: number; className?: string }) {
  const accounts = useAccounts((s) => s.list);
  const snapshots = useUsage((s) => s.snapshots);
  const errors = useUsage((s) => s.errors);
  const snapshot = pooled(provider, snapshots, accounts);
  const error = poolMembers(provider, snapshots, accounts).find((m) => m.counted && errors[m.key]) ? errors[provider] ?? "Refresh failed" : errors[provider];
  if (isSnapshotUnusable(snapshot, error)) {
    return (
      <LimitRing left={0} size={size} className={className}>
        <ProviderIcon provider={provider} size={Math.round(size * 0.45)} />
      </LimitRing>
    );
  }
  const window = tightest(snapshot);
  if (!window) return <ProviderIcon provider={provider} size={Math.round(size * 0.6)} />;
  return (
    <LimitRing left={leftNow(window)} size={size} className={className}>
      <ProviderIcon provider={provider} size={Math.round(size * 0.45)} />
    </LimitRing>
  );
}

/** One account's own ring: its tightest window, with the percent left inside. */
function AccountRing({ snapshot, error, size = 30 }: { snapshot: Snapshot; error?: string; size?: number }) {
  if (isSnapshotUnusable(snapshot, error)) {
    return (
      <span className="inline-flex size-[30px] shrink-0 items-center justify-center rounded-full font-mono text-[8px] text-warning shadow-sm" title={error ?? "Reading expired — refresh to update"}>
        —
      </span>
    );
  }
  const window = tightest(snapshot);
  if (!window) return null;
  const left = leftNow(window);
  return (
    <LimitRing left={left} size={size}>
      <span className="font-mono text-[8px] font-medium text-fg" title={`${window.label}: ${Math.round(left)}% left`}>
        {Math.round(left)}%
      </span>
    </LimitRing>
  );
}

/** One window of one account: label, bar, % left, and on its own line the exact reset time (and exact run-out time when projected). */
function AccountWindowRow({ memberKey, window: w, samples, stale = false }: { memberKey: string; window: UsageWindow; samples: Record<string, [number, number][]>; stale?: boolean }) {
  const now = Date.now();
  const unverifiedReset = w.resetsAt !== null && w.resetsAt <= now && stale;
  const left = unverifiedReset ? 0 : leftNow(w, now);
  const outAt = unverifiedReset ? null : runsOutAt(memberKey, w, samples, now);
  const reset = w.resetsAt
    ? w.resetsAt > now
      ? `resets ${resetWhen(w.resetsAt, now)}`
      : unverifiedReset
        ? "reset — refresh to update"
        : "reset — awaiting refresh"
    : null;
  const title = w.resetsAt ? new Date(w.resetsAt).toLocaleString() : undefined;
  return (
    <div className="space-y-0.5 text-[11px]">
      <div className="flex items-center gap-1.5">
        <span className="w-11 shrink-0 truncate text-fg-muted">{w.label}</span>
        <span className="h-1 min-w-8 flex-1 overflow-hidden rounded-full bg-hover">
          {!unverifiedReset && (
            <span className="block h-full rounded-full transition-[width,background-color] duration-700 ease-out" style={{ width: `${left}%`, background: levelColor(left) }} />
          )}
        </span>
        <span className={cn("w-9 shrink-0 text-right font-mono text-[10px]", unverifiedReset ? "text-warning" : "text-fg")}>
          {unverifiedReset ? "—" : `${Math.round(left)}%`}
        </span>
      </div>
      {(reset || outAt) && (
        <div className={cn("pl-[50px] text-[10px] leading-snug", unverifiedReset ? "text-warning" : "text-fg-subtle")} title={title}>
          {reset}
          {outAt && <span className="text-warning">{reset ? " · " : ""}at this pace runs out {resetWhen(outAt, now)}</span>}
        </div>
      )}
    </div>
  );
}

/** "62%" next to a provider in pickers; dimmed reset hint when it's nearly out. */
export function UsageHint({ provider }: { provider: string }) {
  const accounts = useAccounts((s) => s.list);
  const snapshots = useUsage((s) => s.snapshots);
  const snapshot = pooled(provider, snapshots, accounts);
  const window = tightest(snapshot);
  if (!window) return null;
  const left = Math.round(leftNow(window));
  return (
    <span
      className="font-mono text-[10px]"
      style={{ color: left < 30 ? levelColor(left) : "var(--color-fg-subtle)" }}
      title={`${left}% of the ${window.label.toLowerCase()} limit left`}
    >
      {left < 10 && window.resetsAt ? `${left}% · resets ${when(window.resetsAt)}` : `${left}%`}
    </span>
  );
}

interface WindowProps {
  window: UsageWindow;
  /** When it runs out at the current pace, if before it resets. */
  outAt: number | null;
  /** Readings so far ([at, used%]), for the line. */
  samples: [number, number][];
  /** Pooled over several accounts: the shown reset is the first account's. */
  firstReset?: boolean;
  /** True when the underlying reading is stale or the latest refresh failed. */
  stale?: boolean;
}

/** A limit as a card: what's left (colored by level), a bar, when it resets and, when the pace
 *  runs it out first, a warning. Same as the native usage popover. */
function WindowBar({ window, outAt, firstReset, stale = false }: WindowProps) {
  const now = Date.now();
  const unverifiedReset = window.resetsAt !== null && window.resetsAt <= now && stale;
  const left = unverifiedReset ? 0 : leftNow(window, now);
  return (
    <div className="space-y-1.5 rounded-lg bg-panel p-3 shadow-sm">
      <div className="flex items-baseline gap-2">
        <span className="flex-1 text-xs text-fg-muted">{window.label}</span>
        {unverifiedReset ? (
          <span className="text-lg font-semibold text-warning">—</span>
        ) : (
          <>
            <span className="text-lg font-semibold" style={{ color: levelColor(left) }}>
              {Math.round(left)}%
            </span>
            <span className="text-[11px] text-fg-subtle">left</span>
          </>
        )}
      </div>
      <span className="block h-1.5 overflow-hidden rounded-full bg-active">
        {!unverifiedReset && (
          <span className="block h-full rounded-full transition-[width,background-color] duration-700 ease-out" style={{ width: `${left}%`, background: levelColor(left) }} />
        )}
      </span>
      {window.resetsAt && (
        <div className={cn("text-[11px]", unverifiedReset ? "text-warning" : "text-fg-subtle")} title={new Date(window.resetsAt).toLocaleString()}>
          {window.resetsAt > now
            ? `${firstReset ? "first resets" : "resets"} ${resetWhen(window.resetsAt, now)}`
            : unverifiedReset
              ? "Window reset — refresh to update"
              : "Reset — awaiting refresh"}
        </div>
      )}
      {!unverifiedReset && outAt && (
        <div className="flex items-center gap-1.5 rounded-md bg-warning/10 px-2 py-1 text-[11px] text-warning">
          <AlertTriangle size={11} /> Runs out {resetWhen(outAt, now)} at this pace
        </div>
      )}
    </div>
  );
}

/** How long each kind of window runs, to place its start on the time axis. */
const SPAN: Record<string, number> = { session: 5 * 3600_000, week: 7 * 86400_000, "month-credit": 30 * 86400_000 };

const clock = (t: number, long: boolean) =>
  new Date(t).toLocaleString(undefined, long ? { weekday: "short", day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" } : { hour: "2-digit", minute: "2-digit" });

/** What's left of a window over its run so far, from the readings kept for the run-out projection. */
function WindowLine({ window: w, outAt, samples, firstReset, stale = false }: WindowProps) {
  const [hover, setHover] = useState<number | null>(null);
  const now = Date.now();
  const unverifiedReset = w.resetsAt !== null && w.resetsAt <= now && stale;
  const left = leftNow(w, now);
  const live = w.resetsAt !== null && w.resetsAt > now;
  const span = SPAN[w.kind] ?? SPAN[w.kind.split("-")[0]];
  // Readings as [at, % left], ending at the current value now.
  const points: [number, number][] = live ? (samples ?? []).filter(([t]) => t <= now).map(([t, used]) => [t, 100 - used]) : [];
  const windowStart = live && span ? w.resetsAt! - span : null;
  const start = Math.min(windowStart ?? Infinity, points[0]?.[0] ?? Infinity, now - 3600_000);
  // A window starts full.
  if (windowStart !== null && (points[0]?.[0] ?? now) > windowStart) points.unshift([windowStart, 100]);
  if (!points.length) points.push([start, left]);
  points.push([now, left]);
  const end = live ? w.resetsAt! : now;
  const x = (t: number) => ((t - start) / (end - start)) * 1000;
  const line = points.map(([t, v]) => `${x(t)},${100 - v}`).join(" ");
  const long = end - start > 86400_000;
  // Value at a time: the last reading at or before it.
  const at = (t: number) => [...points].reverse().find(([pt]) => pt <= t)?.[1] ?? points[0][1];
  const hoverAt = hover !== null ? start + hover * (end - start) : null;
  const color = levelColor(left);

  return (
    <div className="space-y-1">
      <div className="flex items-baseline gap-2 text-xs">
        <span className="flex-1 text-fg-muted">{w.label}</span>
        <span className={cn("font-mono text-[11px]", unverifiedReset ? "text-warning" : "text-fg")}>
          {unverifiedReset ? "—" : `${Math.round(left)}% left`}
        </span>
      </div>
      <div
        className="relative h-16 rounded-md bg-app shadow-sm"
        onMouseMove={(e) => {
          const r = e.currentTarget.getBoundingClientRect();
          const f = (e.clientX - r.left) / r.width;
          // Only the past has readings.
          setHover(Math.max(0, Math.min(f, (now - start) / (end - start))));
        }}
        onMouseLeave={() => setHover(null)}
      >
        {[0, 50, 100].map((t) => (
          <div key={t} className={cn("absolute inset-x-0", t === 100 ? "" : "")} style={{ top: `${t}%` }} />
        ))}
        {live && <div className="absolute inset-y-0" style={{ left: `${x(now) / 10}%` }} title="Now" />}
        <svg className="absolute inset-0 h-full w-full overflow-visible" viewBox="0 0 1000 100" preserveAspectRatio="none">
          <polygon points={`${x(points[0][0])},100 ${line} ${x(now)},100`} fill={color} opacity={0.12} />
          <polyline points={line} fill="none" stroke={color} strokeWidth={1.75} strokeLinejoin="round" strokeLinecap="round" vectorEffect="non-scaling-stroke" />
          {outAt && (
            <line x1={x(now)} y1={100 - left} x2={x(outAt)} y2={100} stroke="var(--color-warning)" strokeWidth={1.5} strokeDasharray="4 3" vectorEffect="non-scaling-stroke" />
          )}
        </svg>
        <span className="absolute size-2 -translate-1/2 rounded-full border-app" style={{ left: `${x(now) / 10}%`, top: `${100 - left}%`, background: color }} />
        {hoverAt !== null && (
          <>
            <div className="absolute inset-y-0" style={{ left: `${hover! * 100}%` }} />
            <div
              className="pointer-events-none absolute -top-1 z-10 w-max -translate-y-full rounded-md border border-border-strong bg-panel px-2 py-1 text-[11px] shadow-lg"
              style={hover! < 0.5 ? { left: `${hover! * 100}%` } : { right: `${(1 - hover!) * 100}%` }}
            >
              <span className="text-fg-muted">{clock(hoverAt, long)}</span> <span className="font-mono text-fg">{Math.round(at(hoverAt))}% left</span>
            </div>
          </>
        )}
      </div>
      <div className="flex justify-between font-mono text-[10px] text-fg-subtle">
        <span>{clock(start, long)}</span>
        <span>{live ? clock(end, long) : "now"}</span>
      </div>
      <div className={cn("text-[11px]", unverifiedReset ? "text-warning" : "text-fg-subtle")} title={w.resetsAt ? new Date(w.resetsAt).toLocaleString() : undefined}>
        {w.resetsAt && (live ? `${firstReset ? "first resets" : "resets"} ${resetWhen(w.resetsAt, now)}` : unverifiedReset ? "Window reset — refresh to update" : "Reset — awaiting refresh")}
        {!unverifiedReset && outAt && <span className="text-warning"> · at this pace runs out {resetWhen(outAt, now)}</span>}
      </div>
    </div>
  );
}

/** Providers with known limits; re-renders as countdowns move. */
function useLimited() {
  const snapshots = useUsage((s) => s.snapshots);
  const providers = useWorkspaces((s) => s.providers);
  const [, tick] = useState(0);

  useEffect(() => {
    // Countdowns and resets move on their own.
    const timer = window.setInterval(() => tick((n) => n + 1), 30_000);
    return () => window.clearInterval(timer);
  }, []);

  const accounts = useAccounts((s) => s.list);
  const installed = (id: string) => providers.some((p) => p.id === id && p.installed);
  // One entry per agent, its accounts pooled (other accounts are kept under "claude:account-2").
  const ids = [...new Set(Object.keys(snapshots).map((k) => k.split(":")[0]))].filter(installed);
  const limited = ids.flatMap((id) => pooled(id, snapshots, accounts) ?? []).filter((s) => s.windows.length > 0);
  return { limited, installed };
}

/** Codex's redeemable rate limit resets: pick one to put the 5-hour and weekly limits back to full. */
function CodexResets({ count }: { count: number }) {
  const [credits, setCredits] = useState<ResetCredit[] | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [message, setMessage] = useState<{ text: string; error?: boolean } | null>(null);

  const run = async (key: string, work: () => Promise<void>) => {
    setBusy(key);
    setMessage(null);
    try {
      await work();
    } catch (e) {
      setMessage({ text: String(e), error: true });
    } finally {
      setBusy(null);
    }
  };
  const open = () => run("list", async () => {
    const list = await listCodexResets();
    setCredits(list);
    if (!list.length) setMessage({ text: "No resets available right now." });
  });
  const redeem = (credit: ResetCredit) => run(credit.id, async () => {
    const { code } = await redeemCodexReset(credit.id);
    setMessage({ text: resetOutcomeText(code), error: code !== "reset" && code !== "nothing_to_reset" });
    setCredits(null);
  });

  if (count <= 0 && !message) return null;
  return (
    <div className="space-y-1.5 rounded-md bg-hover/40 p-2 text-[11px] shadow-sm">
      <div className="flex items-center gap-2">
        <RotateCcw size={12} className="text-fg-muted" />
        <span className="flex-1 text-fg-muted">{count > 0 ? `${count} limit reset${count === 1 ? "" : "s"} available` : "Limit resets"}</span>
        {count > 0 && (credits === null ? (
          <button type="button" onClick={() => void open()} disabled={busy !== null}
            className="rounded px-1.5 py-0.5 text-fg hover:bg-hover disabled:opacity-50">
            {busy === "list" ? "Loading…" : "Use a reset…"}
          </button>
        ) : (
          <button type="button" onClick={() => setCredits(null)} disabled={busy !== null} className="rounded px-1.5 py-0.5 text-fg-subtle hover:bg-hover hover:text-fg">Cancel</button>
        ))}
      </div>
      {credits?.map((c) => (
        <div key={c.id} className="flex items-center gap-2 pl-5">
          <div className="min-w-0 flex-1">
            <div className="truncate text-fg">{c.title ?? "Full reset (5-hour + weekly)"}</div>
            <div className="text-fg-subtle">{c.expiresAt ? `expires ${when(c.expiresAt)}` : c.description ?? "doesn't expire"}</div>
          </div>
          <button type="button" onClick={() => void redeem(c)} disabled={busy !== null} aria-busy={busy === c.id}
            className="shrink-0 rounded bg-accent px-2 py-0.5 font-medium text-on-accent hover:opacity-90 disabled:opacity-50">
            {busy === c.id ? "Resetting…" : "Reset now"}
          </button>
        </div>
      ))}
      {message && <p role="status" className={message.error ? "text-warning" : "text-fg-subtle"}>{message.text}</p>}
    </div>
  );
}

const CARD = "w-[360px] max-h-[min(82vh,760px)] overflow-y-auto space-y-3 rounded-lg border border-border-strong bg-panel-raised p-3 shadow-xl";

/** Every agent's limits (its accounts pooled) as bars or lines.
 *  `accounts` adds what each account has left under its agent (collapsed behind a toggle
 *  when `accountsCollapsed` is set, as in the popups); `spend` adds OpenCode's
 *  spend today (Settings only — the title bar popup shows limits only). */
export function Limits({ chart = "bars", refresh = true, accounts: showAccounts = false, accountsCollapsed = false, spend: showSpend = true }: { chart?: ChartKind; refresh?: boolean; accounts?: boolean; accountsCollapsed?: boolean; spend?: boolean }) {
  const snapshots = useUsage((s) => s.snapshots);
  const samples = useUsage((s) => s.samples);
  const opencode = useUsage((s) => s.opencode);
  const providers = useWorkspaces((s) => s.providers);
  const errors = useUsage((s) => s.errors);
  const { limited, installed } = useLimited();
  const accounts = useAccounts((s) => s.list);
  const claudeInstalled = installed("claude");
  const showOpencode = showSpend && installed("opencode") && opencode !== null;
  // Errors of accounts that don't count (disabled, signed out, removed) don't matter here.
  const counts = (key: string) => {
    if (key === "opencode") return showSpend;
    const provider = key.split(":")[0];
    return installed(provider) && (key === provider || poolMembers(provider, snapshots, accounts).some((m) => m.key === key && m.counted));
  };
  const Window = chart === "line" ? WindowLine : WindowBar;
  return (
    <div className="space-y-4">
      {refresh && <div className="flex justify-end"><RefreshUsageButton /></div>}
      {Object.entries(errors).map(([key, error]) => error && counts(key) && (
        <p key={key} role="status" className="text-[11px] text-warning">
          {providerName(providers, key.split(":")[0])}{key.includes(":") && ` (${accountLabel(key, accounts)})`}: {error}{(snapshots[key] || (key === "opencode" && opencode)) && " Previous reading kept."}
        </p>
      ))}
      {limited.map((s) => {
        const members = poolMembers(s.provider, snapshots, accounts);
        const pool = members.filter((m) => m.counted && m.snapshot?.windows.length);
        const hasError = Boolean(errors[s.provider]) || members.some((m) => m.counted && Boolean(errors[m.key]));
        const stale = isSnapshotStale(s) || hasError;
        return (
          <section key={s.provider} className="space-y-2">
            <header className="flex items-center gap-2 text-[13px]">
              <ProviderIcon provider={s.provider} />
              <span className="flex-1 font-medium text-fg">
                {providerName(providers, s.provider)}
                {pool.length > 1 && (
                  <span className="font-normal text-fg-muted" title={pool.map((m) => `${m.label}: ${accountLeft(m.snapshot!)}`).join("\n")}> · {pool.length} accounts</span>
                )}
              </span>
              <span className={cn("text-[10px]", isSnapshotStale(s) ? "text-warning" : "text-fg-subtle")} title={new Date(s.at).toLocaleString()}>
                {isSnapshotStale(s) && "Stale · "}
                {Date.now() - s.at < 120_000 ? "just now" : `${duration(Date.now() - s.at)} ago`}
              </span>
            </header>
            {s.windows.map((w) => (
              <Window
                key={w.kind}
                window={w}
                outAt={pooledRunsOutAt(s.provider, w.kind, snapshots, accounts, samples)}
                samples={pooledSamples(s.provider, w.kind, snapshots, accounts, samples)}
                firstReset={pool.length > 1}
                stale={stale}
              />
            ))}
            {showAccounts && members.length > 1 && <AccountBreakdown members={members} samples={samples} provider={s.provider} providerLabel={providerName(providers, s.provider)} startCollapsed={accountsCollapsed} />}
            {s.provider === "codex" && <CodexResets count={snapshots.codex?.resetCredits ?? 0} />}
          </section>
        );
      })}
      {showOpencode && opencode && (
        <section className="flex items-center gap-2 text-[13px]">
          <ProviderIcon provider="opencode" />
          <span className="flex-1 font-medium text-fg">{providerName(providers, "opencode")}</span>
          <span className="font-mono text-[11px] text-fg-muted">
            today {tokens(opencode.tokens)} tokens · ${opencode.cost.toFixed(2)}
          </span>
        </section>
      )}
      {limited.length === 0 && !showOpencode && <p className="text-[11px] text-fg-subtle">No usage reported yet. Refresh to check your signed-in accounts.</p>}
      {!claudeInstalled || limited.some((s) => s.provider === "claude") ? null : (
        <p className="text-[11px] text-fg-subtle">Sign in through Claude Code, then refresh to read your plan limits.</p>
      )}
    </div>
  );
}

/** "5-hour 78% · Weekly 98% left": what each window has left, in order. */
const accountLeft = (s: Snapshot) => s.windows.map((w) => `${w.label} ${Math.round(leftNow(w))}%`).join(" · ") + " left";

/** Each account on its own: its ring (tightest window) plus every window's bar and reset time.
 *  The pooled bars above are the average of these accounts. Behind a toggle under its
 *  provider's pooled bars; `startCollapsed` (the popups) hides the accounts until it's opened. */
export function AccountBreakdown({ members, samples, provider, providerLabel, startCollapsed = false }: { members: PoolMember[]; samples: Record<string, [number, number][]>; provider: string; providerLabel: string; startCollapsed?: boolean }) {
  const color = PROVIDER_COLORS[provider] ?? "var(--color-fg-muted)";
  const errors = useUsage((s) => s.errors);
  const [open, setOpen] = useState(!startCollapsed);
  const bodyId = useId();
  return (
    <div className="pt-2">
      <button
        type="button"
        onClick={() => setOpen((o) => !o)}
        aria-expanded={open}
        aria-controls={bodyId}
        className="flex w-full items-center justify-between gap-2 pb-0.5 text-left"
        title={open ? `Hide ${providerLabel} accounts` : `Show ${providerLabel} accounts`}
      >
        <span className="flex items-center gap-1.5 text-[10px] font-medium tracking-wide text-fg-subtle uppercase">
          <ProviderIcon provider={provider} size={10} />
          <span>
            Per account · <span style={{ color }}>{providerLabel}</span>
          </span>
        </span>
        <span className="flex shrink-0 items-center gap-1.5">
          {open ? (
            <span className="text-[10px] font-normal tracking-normal text-fg-subtle normal-case">above = average</span>
          ) : (
            <span className="text-[10px] font-normal tracking-normal text-fg-subtle normal-case">{members.length} accounts</span>
          )}
          <ChevronDown size={12} className={cn("text-fg-subtle transition-transform duration-200", open && "rotate-180")} />
        </span>
      </button>
      {open && (
        <div id={bodyId}>
          {members.map((m, i) => (
            <div key={m.id} className={cn("py-1.5", i > 0 && "", !m.counted && "opacity-60")}>
            <div className="flex items-center gap-2">
              <span className="relative shrink-0" title={[`${providerLabel} · ${m.label}`, m.email].filter(Boolean).join(" · ")}>
                {m.snapshot?.windows.length ? (
                  <AccountRing snapshot={m.snapshot} error={errors[m.key]} />
                ) : (
                  <span className="inline-flex size-[30px] shrink-0 items-center justify-center rounded-full font-mono text-[8px] text-fg-subtle shadow-sm">—</span>
                )}
                <span className="absolute -right-1 -bottom-1 flex rounded-full bg-panel-raised p-[2px] shadow-sm">
                  <ProviderIcon provider={provider} size={8} />
                </span>
              </span>
              <span className="min-w-0 flex-1">
                <span className="block truncate text-xs font-medium text-fg">
                  <span style={{ color }}>{providerLabel}</span>
                  <span className="font-normal text-fg-subtle"> · </span>
                  {m.label}
                  {!m.counted && <span className="ml-1.5 text-[10px] font-normal text-fg-subtle">not counted</span>}
                </span>
                {m.email && (
                  <span className="block truncate text-[10px] text-fg-subtle" title={m.email}>
                    {m.email}
                  </span>
                )}
              </span>
              {m.snapshot ? (
                <span className={cn("shrink-0 text-[10px]", Date.now() - m.snapshot.at > 10 * 60_000 ? "text-warning" : "text-fg-subtle")} title={new Date(m.snapshot.at).toLocaleString()}>
                  {Date.now() - m.snapshot.at < 120_000 ? "just now" : `${duration(Date.now() - m.snapshot.at)} ago`}
                </span>
              ) : (
                <span className="shrink-0 text-[10px] text-fg-subtle">no reading</span>
              )}
            </div>
            {m.snapshot?.windows.length ? (
              <div className="mt-1 space-y-1 pl-[38px]">
                {m.snapshot.windows.map((w) => (
                  <AccountWindowRow key={w.kind} memberKey={m.key} window={w} samples={samples} stale={isSnapshotStale(m.snapshot!) || Boolean(errors[m.key])} />
                ))}
              </div>
            ) : (
              <p className="mt-0.5 pl-[38px] text-[10px] text-fg-subtle">Refresh to check this account.</p>
            )}
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

function RefreshUsageButton() {
  const busy = useUsage((s) => Object.values(s.refreshing).some(Boolean));
  return (
    <button type="button" onClick={() => void refreshUsage()} disabled={busy} aria-label="Refresh usage limits" aria-busy={busy}
      className="flex items-center gap-1.5 rounded px-1.5 py-1 text-[11px] text-fg-muted hover:bg-hover hover:text-fg disabled:opacity-50">
      <RefreshCw size={12} className={busy ? "animate-spin" : undefined} />
      {busy ? "Refreshing…" : "Refresh"}
    </button>
  );
}

const Heading = ({ children }: { children: React.ReactNode }) => <div className="text-[11px] font-medium tracking-wide text-fg-subtle uppercase">{children}</div>;

/** The title bar's popover: every agent's limits. */
export function UsageDetails({ className }: { className?: string }) {
  return (
    <div className={cn(CARD, className)}>
      <div className="flex items-center justify-between gap-3">
        <Heading>Usage limits</Heading>
        <RefreshUsageButton />
      </div>
      <Limits refresh={false} accounts accountsCollapsed spend={false} />
    </div>
  );
}

/** Title bar: one ring per agent with known limits; click for the details. */
export function UsageMeter() {
  const providers = useWorkspaces((s) => s.providers);
  const errors = useUsage((s) => s.errors);
  const { limited } = useLimited();
  const [open, setOpen] = useState(false);
  const root = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    const close = (e: MouseEvent) => !root.current?.contains(e.target as Node) && setOpen(false);
    const esc = (e: KeyboardEvent) => e.key === "Escape" && setOpen(false);
    window.addEventListener("mousedown", close);
    window.addEventListener("keydown", esc);
    return () => {
      window.removeEventListener("mousedown", close);
      window.removeEventListener("keydown", esc);
    };
  }, [open]);

  if (limited.length === 0) return null;

  const summary = limited
    .map((s) => {
      if (isSnapshotUnusable(s, errors[s.provider])) {
        return `${providerName(providers, s.provider)}: ${errors[s.provider] ? "refresh failed" : "reading expired"}`;
      }
      const w = tightest(s)!;
      return `${providerName(providers, s.provider)}: ${Math.round(leftNow(w))}% of ${w.label.toLowerCase()} left`;
    })
    .join("\n");

  return (
    <div ref={root} className="relative">
      <button
        onClick={() => setOpen((o) => !o)}
        title={summary || "Usage"}
        className={cn("flex items-center gap-1 rounded-md px-1 py-0.5 hover:bg-hover", open && "bg-hover")}
      >
        {limited.map((s) => <UsageRing key={s.provider} provider={s.provider} />)}
      </button>
      {open && <UsageDetails className="anim-menu absolute right-0 z-50 mt-1" />}
    </div>
  );
}

/** A part of the sidebar preview; its heading opens that tab of the Usage page. */
function PreviewSection({ title, onOpen, className, children }: { title: string; onOpen: () => void; className?: string; children: React.ReactNode }) {
  return (
    <section className={cn("space-y-3", className)}>
      <button onClick={onOpen} className="group flex w-full items-center gap-1 text-left" title={`Open ${title.toLowerCase()} in settings`}>
        <Heading>{title}</Heading>
        <ChevronRight size={11} className="text-fg-subtle opacity-0 transition-opacity group-hover:opacity-100" />
      </button>
      {children}
    </section>
  );
}

/** Sidebar footer: opens the Usage page in settings; hovering previews the usage and the limits. */
export function UsageButton({ onOpen, title }: { onOpen: () => void; title: string }) {
  // Anchor point (button's top-left) while the preview is shown.
  const [hover, setHover] = useState<{ left: number; bottom: number } | null>(null);
  const timer = useRef<number | undefined>(undefined);
  const anchor = useRef<HTMLDivElement>(null);
  useEffect(() => () => window.clearTimeout(timer.current), []);
  const enter = () => {
    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => {
      const r = anchor.current?.getBoundingClientRect();
      if (r) setHover({ left: r.left, bottom: window.innerHeight - r.top });
    }, 250);
  };
  const leave = () => {
    window.clearTimeout(timer.current);
    setHover(null);
  };
  const openTab = (tab: UsageTab) => {
    setUsageTab(tab);
    leave();
    onOpen();
  };
  return (
    <div ref={anchor} className="relative" onMouseEnter={enter} onMouseLeave={leave}>
      <button
        onClick={() => {
          leave();
          onOpen();
        }}
        aria-label={title}
        className="rounded p-1 text-fg-subtle hover:bg-hover hover:text-fg"
      >
        <Gauge size={14} />
      </button>
      {hover &&
        // Portaled so the sidebar can't clip it or the main area paint over it; still a React child,
        // so hovering it keeps the preview open. pb bridges the gap to the button.
        createPortal(
          <div className="fixed z-[1000] pb-1" style={{ left: hover.left, bottom: hover.bottom }}>
            <div className={cn(CARD, "anim-menu")}>
              <PreviewSection title="Usage" onOpen={() => openTab("usage")}>
                <UsageSummary />
              </PreviewSection>
              <PreviewSection title="Limits" onOpen={() => openTab("limits")} className="pt-3">
                <Limits accounts accountsCollapsed spend={false} />
              </PreviewSection>
            </div>
          </div>,
          document.body,
        )}
    </div>
  );
}

const CONTEXT_CARD_WIDTH = 280;

/** Pane header: how full the agent's context window is, as a short bar (or a ring) and a percentage; hovering shows what fills it. */
export function ContextMeter({ paneId, provider, ring }: { paneId: string; provider: string; ring?: boolean }) {
  const context = useUsage((s) => s.context[paneId]);
  const [hover, setHover] = useState<{ left: number; top: number } | null>(null);
  // The breakdown and the reading it belongs to.
  const [parts, setParts] = useState<{ at: number; parts: ContextPart[] | null } | null>(null);
  const timer = useRef<number | undefined>(undefined);
  const anchor = useRef<HTMLSpanElement>(null);
  useEffect(() => () => window.clearTimeout(timer.current), []);

  useEffect(() => {
    if (!hover || !context || parts?.at === context.at) return;
    let live = true;
    void contextBreakdown(provider, context).then((p) => live && setParts({ at: context.at, parts: p }));
    return () => {
      live = false;
    };
  }, [hover, context, provider, parts?.at]);

  if (!context) return null;
  const used = Math.min(100, Math.max(0, context.usedPercent));
  const enter = () => {
    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => {
      const r = anchor.current?.getBoundingClientRect();
      if (r) setHover({ left: Math.max(8, Math.min(r.right - CONTEXT_CARD_WIDTH, window.innerWidth - CONTEXT_CARD_WIDTH - 8)), top: r.bottom + 6 });
    }, 200);
  };
  const leave = () => {
    window.clearTimeout(timer.current);
    setHover(null);
  };
  const breakdown = parts?.at === context.at ? parts.parts : undefined;
  const free = Math.max(0, context.window - context.tokens);
  const pct = (n: number) => (context.window ? (n * 100) / context.window : 0);

  return (
    <span ref={anchor} className="flex shrink-0 items-center gap-1" onMouseEnter={enter} onMouseLeave={leave}>
      {ring ? (
        <svg viewBox="0 0 16 16" className="size-3.5 -rotate-90">
          <circle cx="8" cy="8" r="6" fill="none" strokeWidth="2.5" className="stroke-border-strong" />
          <circle
            cx="8"
            cy="8"
            r="6"
            fill="none"
            strokeWidth="2.5"
            strokeLinecap="round"
            pathLength={100}
            strokeDasharray={`${Math.max(used, 3)} 100`}
            className="transition-[stroke-dasharray,stroke] duration-700 ease-out"
            style={{ stroke: contextColor(used) }}
          />
        </svg>
      ) : (
        <span className="h-1 w-8 overflow-hidden rounded-full bg-hover">
          <span
            className="block h-full rounded-full transition-[width,background-color] duration-700 ease-out"
            style={{ width: `${Math.max(used, 3)}%`, background: contextColor(used) }}
          />
        </span>
      )}
      <span className="hidden font-mono text-[10px] @[15rem]:inline" style={{ color: used >= 60 ? contextColor(used) : "var(--color-fg-subtle)" }}>
        {Math.round(used)}%
      </span>
      {hover &&
        createPortal(
          <div
            className="anim-menu pointer-events-none fixed z-[1000] space-y-2.5 rounded-lg border border-border-strong bg-panel-raised p-3 shadow-xl"
            style={{ left: hover.left, top: hover.top, width: CONTEXT_CARD_WIDTH }}
          >
            <div className="flex items-baseline gap-2 text-xs">
              <span className="flex-1 font-medium text-fg">Context</span>
              <span className="font-mono text-[11px] text-fg-muted">
                {tokens(context.tokens)} / {tokens(context.window)} · {Math.round(used)}%
              </span>
            </div>
            <div className="flex h-2 overflow-hidden rounded-full bg-hover">
              {breakdown?.length ? (
                breakdown.map((p) => <span key={p.kind} className="h-full" style={{ width: `${pct(p.tokens)}%`, background: PART_COLORS[p.kind] ?? "var(--color-fg-subtle)" }} />)
              ) : (
                <span className="h-full" style={{ width: `${used}%`, background: contextColor(used) }} />
              )}
            </div>
            {breakdown === undefined ? (
              <div className="text-[11px] text-fg-subtle">Reading the session…</div>
            ) : breakdown?.length ? (
              <div className="space-y-1">
                {breakdown.map((p) => (
                  <Fragment key={p.kind}>
                    <ContextRow color={PART_COLORS[p.kind] ?? "var(--color-fg-subtle)"} label={p.label} tokens={p.tokens} percent={pct(p.tokens)} />
                    {p.sources?.map((s) => (
                      <ContextRow key={s.label} label={s.label} tokens={s.tokens} percent={pct(s.tokens)} nested />
                    ))}
                  </Fragment>
                ))}
                <ContextRow color="var(--color-hover)" label="Free space" tokens={free} percent={pct(free)} muted />
                <div className="pt-1 text-[10px] text-fg-subtle">Estimated from the session's conversation.</div>
              </div>
            ) : (
              <div className="text-[11px] text-fg-subtle">{tokens(free)} tokens free. No breakdown for this session.</div>
            )}
          </div>,
          document.body,
        )}
    </span>
  );
}

/** A row of the context card; `nested` rows break down the row above (no colour of their own). */
function ContextRow({ color, label, tokens: n, percent, muted, nested }: { color?: string; label: string; tokens: number; percent: number; muted?: boolean; nested?: boolean }) {
  return (
    <div className={cn("flex items-center gap-2", nested ? "pl-4 text-[10px]" : "text-[11px]")}>
      {nested ? (
        <span className="w-2 shrink-0 text-center text-fg-subtle">·</span>
      ) : (
        <span className="size-2 shrink-0 rounded-sm" style={{ background: color, outline: muted ? "1px solid var(--color-border-strong)" : undefined }} />
      )}
      <span className={cn("flex-1 truncate", muted ? "text-fg-subtle" : "text-fg-muted")}>{label}</span>
      <span className="font-mono text-fg">{tokens(n)}</span>
      <span className="w-10 text-right font-mono text-fg-subtle">{percent < 1 && n > 0 ? "<1" : Math.round(percent)}%</span>
    </div>
  );
}
