import { useEffect, useMemo, useState, useSyncExternalStore } from "react";
import { pref } from "./ui/prefs";
import { flushSync } from "react-dom";
import type { ClientState, DesktopClient } from "./client";

import { depthOf, parseRoute, stepTrail, tabOf, type Route } from "./routes";
export { TABS, TAB_PATH, parseRoute, tabOf, type Route, type Tab } from "./routes";

let current = location.hash;
const routeListeners = new Set<() => void>();
/** Hashes visited in this session, newest last: Back pops one when there is one. */
const trail: string[] = [current];

window.addEventListener("hashchange", () => {
  const before = parseRoute(current);
  const next = location.hash;
  if (next === current) return;
  const after = parseRoute(next);
  const t = stepTrail(trail, next);
  trail.splice(0, trail.length, ...t);
  const apply = () => {
    current = next;
    flushSync(() => routeListeners.forEach((fn) => fn()));
  };
  const start = (document as { startViewTransition?: (cb: () => void) => unknown }).startViewTransition?.bind(document);
  // A started thread takes over the Start screen in place: no slide, it's the same page.
  const inPlace = before.name === "start" && after.name === "pane";
  const animate = !!start && !inPlace && !matchMedia("(prefers-reduced-motion: reduce)").matches && next !== current;
  if (!animate) return apply();
  const tabs = tabOf(before) && tabOf(after);
  document.documentElement.dataset.nav = tabs ? "tab" : depthOf(after) >= depthOf(before) ? "forward" : "back";
  start!(apply);
});

/** Back: the previous screen of this session, or `fallback` when the app was opened right here. */
export function goBack(fallback: string) {
  if (trail.length > 1) history.back();
  else location.replace(`#${fallback}`);
}

const subscribeRoute = (fn: () => void) => {
  routeListeners.add(fn);
  return () => void routeListeners.delete(fn);
};

export function useRoute(): Route {
  const hash = useSyncExternalStore(subscribeRoute, () => current);
  return useMemo(() => parseRoute(hash), [hash]);
}

/** First messages sent from the "new" screen, shown in the thread until the desktop echoes them. */
export const firstMessages = new Map<string, string>();

export function go(path: string) {
  location.hash = path;
}

/** Update the route in place (without adding a history entry or sliding screens). */
export function replaceRoute(path: string) {
  const next = path.startsWith("#") ? path : `#${path}`;
  if (next === current) return;
  history.replaceState(null, "", location.pathname + location.search + next);
  current = next;
  routeListeners.forEach((fn) => fn());
}

/** A tiny tap on phones that support it (Android); no-op elsewhere. */
export function haptic(pattern: number | number[] = 8) {
  if (!pref("haptics")) return;
  try {
    navigator.vibrate?.(pattern);
  } catch {
    /* unsupported */
  }
}

/** CSS-ident-safe name for view-transition-name. */
export const vtName = (kind: string, id: string) => `${kind}-${id.replace(/[^a-zA-Z0-9_-]/g, "_")}`;

export function useClient(client: DesktopClient): ClientState {
  return useSyncExternalStore(client.subscribe, client.getState);
}

/** Re-render every `ms` (for relative timestamps); 0 stops. */
export function useTick(ms: number) {
  const [, set] = useState(0);
  useEffect(() => {
    if (ms <= 0) return;
    const t = setInterval(() => set((n) => n + 1), ms);
    return () => clearInterval(t);
  }, [ms]);
}

export function ago(ts: number | null): string {
  if (!ts) return "";
  const s = Math.max(0, Math.round((Date.now() - ts) / 1000));
  if (s < 45) return "now";
  const m = Math.round(s / 60);
  if (m < 60) return `${m}m`;
  const h = Math.round(m / 60);
  if (h < 24) return `${h}h`;
  return `${Math.round(h / 24)}d`;
}

export const isIOS = () => /iPad|iPhone|iPod/.test(navigator.userAgent) || (navigator.platform === "MacIntel" && navigator.maxTouchPoints > 1);
export const isStandalone = () =>
  matchMedia("(display-mode: standalone)").matches || (navigator as Navigator & { standalone?: boolean }).standalone === true;
