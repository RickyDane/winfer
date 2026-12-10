import { useSyncExternalStore } from "react";

/**
 * Messages that haven't reached the machine yet: queued while it's unreachable (sent when it's back,
 * in order) or failed (shown with Retry). Kept for the session, across screens.
 */
export interface Outgoing {
  id: string;
  paneId: string;
  text: string;
  state: "queued" | "sending" | "failed";
  error?: string;
  at: number;
}

export type OutboxAction =
  | { t: "queue"; item: Outgoing }
  | { t: "sending"; id: string }
  | { t: "failed"; id: string; error: string }
  | { t: "retry"; id: string }
  | { t: "sent"; id: string };

export function outboxReducer(list: Outgoing[], a: OutboxAction): Outgoing[] {
  switch (a.t) {
    case "queue":
      return [...list, a.item];
    case "sending":
      return list.map((o) => (o.id === a.id ? { ...o, state: "sending" as const, error: undefined } : o));
    case "failed":
      return list.map((o) => (o.id === a.id ? { ...o, state: "failed" as const, error: a.error } : o));
    case "retry":
      return list.map((o) => (o.id === a.id ? { ...o, state: "queued" as const, error: undefined } : o));
    case "sent":
      return list.filter((o) => o.id !== a.id);
  }
}

/** The next message to send for a pane: the oldest queued one, unless one is already on its way. */
export function nextToSend(list: Outgoing[], paneId: string): Outgoing | null {
  const mine = list.filter((o) => o.paneId === paneId);
  if (mine.some((o) => o.state === "sending")) return null;
  return mine.find((o) => o.state === "queued") ?? null;
}

let items: Outgoing[] = [];
const listeners = new Set<() => void>();
let seq = 0;
export function outbox(a: OutboxAction) {
  items = outboxReducer(items, a);
  listeners.forEach((fn) => fn());
}
export const newOutgoing = (paneId: string, text: string): Outgoing => ({ id: `out-${Date.now()}-${++seq}`, paneId, text, state: "queued", at: Date.now() });
export const outboxNow = () => items;
const subscribe = (fn: () => void) => {
  listeners.add(fn);
  return () => void listeners.delete(fn);
};
export const useOutbox = () => useSyncExternalStore(subscribe, () => items);
