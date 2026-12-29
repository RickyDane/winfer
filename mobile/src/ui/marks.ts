import { useSyncExternalStore } from "react";

/** Phone-side marks on threads: pinned (first in their section). */
const PINNED = "winfer.pinned";
const listeners = new Set<() => void>();

function load<T>(key: string, fallback: T): T {
  try {
    return JSON.parse(localStorage.getItem(key) || "null") ?? fallback;
  } catch {
    return fallback;
  }
}
let pinned: ReadonlySet<string> = new Set(load<string[]>(PINNED, []));
let snapshot = { pinned };

function save() {
  try {
    localStorage.setItem(PINNED, JSON.stringify([...pinned]));
  } catch {
    /* private mode */
  }
  snapshot = { pinned };
  listeners.forEach((fn) => fn());
}

export function togglePin(key: string) {
  const next = new Set(pinned);
  if (!next.delete(key)) next.add(key);
  pinned = next;
  save();
}

const subscribe = (fn: () => void) => {
  listeners.add(fn);
  return () => void listeners.delete(fn);
};
export const useMarks = () => useSyncExternalStore(subscribe, () => snapshot);
