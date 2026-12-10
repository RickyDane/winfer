import { useSyncExternalStore } from "react";

/** This phone's own on/off settings (stored locally, not on the desktop). */
export type Pref = "haptics" | "banner";
const KEY: Record<Pref, string> = { haptics: "winfer.haptics", banner: "winfer.banner" };
const subs = new Set<() => void>();

export function pref(p: Pref): boolean {
  try {
    return localStorage.getItem(KEY[p]) !== "0";
  } catch {
    return true;
  }
}

export function setPref(p: Pref, on: boolean) {
  try {
    localStorage.setItem(KEY[p], on ? "1" : "0");
  } catch {
    /* private mode */
  }
  subs.forEach((f) => f());
}

const subscribe = (f: () => void) => (subs.add(f), () => void subs.delete(f));
export const usePref = (p: Pref) => useSyncExternalStore(subscribe, () => pref(p));
