import { useSyncExternalStore } from "react";
import type { ReadMarks } from "./threadList";

/** Phone-side marks on threads: read (Ready → Done) and pinned (first in their section). */
const READ = "winfer.read";
const PINNED = "winfer.pinned";
const listeners = new Set<() => void>();

function load<T>(key: string, fallback: T): T {
  try {
    return JSON.parse(localStorage.getItem(key) || "null") ?? fallback;
  } catch {
    return fallback;
  }
}
let read: ReadMarks = load(READ, {});
let pinned: ReadonlySet<string> = new Set(load<string[]>(PINNED, []));
let snapshot = { read, pinned };

function save() {
  try {
    localStorage.setItem(READ, JSON.stringify(read));
    localStorage.setItem(PINNED, JSON.stringify([...pinned]));
  } catch {
    /* private mode */
  }
  snapshot = { read, pinned };
  listeners.forEach((fn) => fn());
}

export function markRead(key: string, at: number) {
  read = { ...read, [key]: at };
  save();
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
