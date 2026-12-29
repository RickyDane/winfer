import { useEffect, useState } from "react";
import type { DesktopClient } from "../client";
import type { UsageProvider, UsageWindow } from "../protocol";

/** Plan limits from the primary machine, cached a minute so sheets open with numbers. */
let cache: { at: number; providers: UsageProvider[]; autoSwitch?: boolean } | null = null;
let inflight: Promise<UsageProvider[]> | null = null;

export function fetchUsage(client: DesktopClient, force = false): Promise<UsageProvider[]> {
  if (!force && cache && Date.now() - cache.at < 60_000) return Promise.resolve(cache.providers);
  if (inflight) return inflight;
  inflight = client
    .request({ t: "usage.get" })
    .then((r) => {
      const providers = r.t === "usage" ? r.providers : [];
      cache = { at: Date.now(), providers, autoSwitch: r.t === "usage" ? r.autoSwitch : undefined };
      return providers;
    })
    .finally(() => (inflight = null));
  return inflight;
}

export function useUsage(client: DesktopClient): { providers: UsageProvider[] | null; refresh: () => void; loading: boolean; failed: boolean; autoSwitch: boolean | undefined; setAutoSwitch: (on: boolean) => Promise<void> } {
  const [providers, setProviders] = useState<UsageProvider[] | null>(cache?.providers ?? null);
  const [autoSwitch, setAuto] = useState<boolean | undefined>(cache?.autoSwitch);
  const [n, setN] = useState(0);
  const [loading, setLoading] = useState(true);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    let live = true;
    setLoading(true);
    fetchUsage(client, n > 0).then(
      (p) => live && (setProviders(p), setAuto(cache?.autoSwitch), setFailed(false), setLoading(false)),
      () => live && (setProviders((x) => x ?? []), setFailed(true), setLoading(false)),
    );
    return () => void (live = false);
  }, [client, n]);
  // Feature `usage.accounts`: the desktop's "Auto-switch agents at a limit".
  const setAutoSwitch = async (on: boolean) => {
    const was = autoSwitch;
    setAuto(on);
    try {
      const r = await client.request({ t: "usage.set", autoSwitch: on });
      if (r.t === "ack" && !r.ok) throw new Error(r.error || "The machine didn't change it");
      if (cache) cache.autoSwitch = on;
    } catch (e) {
      setAuto(was);
      throw e;
    }
  };
  return { providers, refresh: () => setN((x) => x + 1), loading, failed, autoSwitch, setAutoSwitch };
}

/** The account in use: the one the desktop names (feature `usage.accounts`), else the first. */
export const activeAccount = (accounts: { active?: boolean }[]) => {
  const i = accounts.findIndex((a) => a.active);
  return i >= 0 ? i : accounts.some((a) => a.active === false) ? -1 : 0;
};

/** The shortest window (the 5-hour one) of a provider's first account: "34% left". */
export function shortWindow(p: UsageProvider | undefined): UsageWindow | null {
  const w = p?.accounts[0]?.windows ?? p?.pooled?.windows ?? [];
  return w[0] ?? null;
}

/** "5h", "Week": a window's short name. */
export const windowName = (w: UsageWindow) => (/5.?h|five/i.test(w.kind + w.label) ? "5h" : /week/i.test(w.kind + w.label) ? "Week" : w.label.replace(/ limit$/i, ""));

/** Usage provider ids as the agents name them (claude, codex, agy…). */
export const usageFor = (providers: UsageProvider[] | null, agent: string | null) =>
  providers?.find((p) => p.id === agent || (agent === "agy" && /gemini|antigravity/i.test(p.id + p.name)) || (agent === "codex" && /codex|openai|chatgpt/i.test(p.id + p.name)));

/** A limit's tone by what's left: "bad" when used up, "low" under 40%. */
export const limitTone = (left: number): "bad" | "low" | null => (left <= 0.5 ? "bad" : left < 40 ? "low" : null);

/** A stretch of time, short: "2h 24m", "3d 4h". */
export function span(ms: number): string {
  const m = Math.max(1, Math.round(ms / 60_000));
  const [d, h, mm] = [Math.floor(m / 1440), Math.floor((m % 1440) / 60), m % 60];
  if (d) return h ? `${d}d ${h}h` : `${d}d`;
  if (h) return mm ? `${h}h ${mm}m` : `${h}h`;
  return `${mm}m`;
}

/** When a limit resets, short: "11:40" today or tomorrow morning, "Mon" this week, else "12 Dec". */
export function resetLabel(at: number | null, now = Date.now()): string {
  if (!at) return "";
  const d = new Date(at);
  if (at - now < 20 * 3600_000) return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", hour12: false });
  if (at - now < 6.5 * 86400_000) return d.toLocaleDateString([], { weekday: "short" });
  return d.toLocaleDateString([], { day: "numeric", month: "short" });
}
