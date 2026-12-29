// The machines connected to the paired computers through WinferConnect (feature `machines`): pure.
import type { ConnectedMachine } from "../protocol";

/** What one paired machine answered; `host` is its name. */
export interface Answer {
  host: string;
  on: boolean;
  items: ConnectedMachine[];
}
/** `hosts`: the paired machines that are connected to it, by name. */
export type Connected = ConnectedMachine & { hosts: string[] };

/** All of them once, however many computers know them: from the one that reaches it and says most. Online ones first. */
export function merge(answers: Answer[]): Connected[] {
  const by = new Map<string, Connected>();
  const says = (m: ConnectedMachine) => (m.online ? 2 : 0) + (m.system ? 1 : 0);
  for (const a of answers)
    for (const m of a.items) {
      const had = by.get(m.id);
      const hosts = [...(had?.hosts ?? []), a.host];
      by.set(m.id, { ...(had && says(had) >= says(m) ? had : m), hosts });
    }
  return [...by.values()].sort((a, b) => Number(b.online) - Number(a.online) || a.name.localeCompare(b.name) || a.id.localeCompare(b.id));
}

const count = (n: number) => (n === 1 ? "1 thread" : `${n} threads`);

/** The line under its name. `ago` words a time that has passed ("5h", "now"). */
export function about(m: ConnectedMachine, ago: (ts: number) => string): string {
  const kind = m.server ? "Server" : "Desktop";
  if (!m.online) {
    const seen = m.lastSeen ? ago(m.lastSeen) : "";
    return [kind, seen === "now" ? "seen just now" : seen && `seen ${seen} ago`].filter(Boolean).join(" · ");
  }
  const busy = m.waiting ? `${m.waiting} waiting for you` : m.working ? `${m.working} working` : m.threads ? count(m.threads) : "";
  return [kind, busy || (m.via === "lan" ? "local network" : m.via === "direct" ? "direct" : "relay")].join(" · ");
}

/** "38 of 64 GB" */
export function size([used, total]: [number, number]): string {
  const gb = (n: number) => (n / 1e9 >= 10 ? Math.round(n / 1e9).toString() : (n / 1e9).toFixed(1).replace(/\.0$/, ""));
  return `${gb(used)} of ${gb(total)} GB`;
}
