import { useSyncExternalStore } from "react";

/** Which sections of the Threads list are open, and which computer's Home the Home tab shows: this phone's own, kept across launches. */
const OPEN = "winfer.sections";
const HOME = "winfer.home";
const subs = new Set<() => void>();

/** Settled and Archived start closed; everything else starts open. */
export const opensByDefault = (key: string) => key !== "settled" && key !== "archived";

function get(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}
function put(key: string, value: string) {
  try {
    localStorage.setItem(key, value);
  } catch {
    /* private mode */
  }
  subs.forEach((f) => f());
}

/** Only what the user changed, so a default can still change. */
function load(): Record<string, boolean> {
  try {
    const v: unknown = JSON.parse(get(OPEN) ?? "{}");
    return v && typeof v === "object" && !Array.isArray(v) ? (v as Record<string, boolean>) : {};
  } catch {
    return {};
  }
}
// Kept in memory too: without storage (private mode) they still open and close.
let open = load();
let home = get(HOME);

export const sectionOpen = (key: string, all: Record<string, boolean> = open) => (Object.hasOwn(all, key) ? all[key] === true : opensByDefault(key));

export function toggleSection(key: string) {
  const next = { ...open };
  if (sectionOpen(key) === opensByDefault(key)) next[key] = !opensByDefault(key);
  else delete next[key];
  open = next;
  put(OPEN, JSON.stringify(open));
}

export function pickHome(key: string) {
  home = key;
  put(HOME, key);
}

const subscribe = (f: () => void) => (subs.add(f), () => void subs.delete(f));
/** The user's changes; ask `sectionOpen` with them. */
export const useSections = () => useSyncExternalStore(subscribe, () => open);
export const usePickedHome = () => useSyncExternalStore(subscribe, () => home);
