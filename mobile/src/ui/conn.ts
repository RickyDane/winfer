import type { ClientState } from "../client";

/** One line of the connection strip under a screen's title. */
export interface StripInfo {
  key: string;
  tone: "bad" | "warn" | "";
  icon: "wifioff" | "alert" | "laptop" | "server" | "lock";
  /** Bold lead ("You're offline."), then the rest. */
  b: string;
  text: string;
  /** Shows a Retry button. */
  retry?: boolean;
  spin?: boolean;
  /** A machine's own strip (away): its id. */
  machine?: string;
}

export const REVOKED = /revoked/i;
const RELAY = /can't reach the relay/i;

const secs = (at: number | null | undefined, now: number) => (at ? Math.max(1, Math.ceil((at - now) / 1000)) : null);

/**
 * What the strip says, worst first: no network, the relay unreachable, our socket down; then each
 * machine that's away (asleep, quit) with how many of its threads wait. Nothing while all is well
 * or on the first connect (no flash on launch).
 */
export function connStrips(state: ClientState, networkUp: boolean, now = Date.now()): StripInfo[] {
  if (state.error && REVOKED.test(state.error)) return [];
  const out: StripInfo[] = [];
  const s = secs(state.retryAt, now);
  const multi = state.machines.length > 1;
  const linkDown = multi ? state.machines.every((m) => m.socket !== "open") : state.socket !== "open";
  if (!networkUp) out.push({ key: "net", tone: "bad", icon: "wifioff", b: "You're offline.", text: s ? `Reconnecting in ${s} s` : "Waiting for a network", retry: true });
  else if (state.error && RELAY.test(state.error)) out.push({ key: "relay", tone: "warn", icon: "alert", b: "Can't reach the relay.", text: "Retrying…", spin: true });
  else if (linkDown && state.socket === "closed")
    out.push({ key: "sock", tone: "bad", icon: "wifioff", b: state.error ? `${state.error.replace(/\.$/, "")}.` : "Not connected.", text: s ? `Reconnecting in ${s} s` : "Reconnecting…", retry: true });
  if (out.length) return out;

  const paused = (machine?: string) => state.panes.filter((p) => (machine ? p.machine === machine : true) && (p.status === "working" || p.status === "needs-input")).length;
  const tail = (n: number) => (n ? ` · ${n} ${n === 1 ? "thread" : "threads"} paused` : "");
  if (multi) {
    for (const m of state.machines) {
      if (m.error && REVOKED.test(m.error)) out.push({ key: m.id, tone: "bad", icon: "lock", b: m.name, text: " removed this phone", machine: m.id });
      else if (m.error && m.socket === "closed") out.push({ key: m.id, tone: "bad", icon: "alert", b: m.name, text: `: ${m.error}`, retry: true, machine: m.id });
      else if (m.socket === "open" && m.desktopOnline === false)
        out.push({ key: m.id, tone: "", icon: m.welcome?.server ? "server" : "laptop", b: m.name, text: ` is offline${tail(paused(m.id))}`, machine: m.id });
    }
    return out;
  }
  if (state.socket === "open" && state.desktopOnline === false) {
    const name = state.welcome?.desktop ?? (state.welcome?.server ? "The server" : "Your computer");
    out.push({ key: "away", tone: "", icon: state.welcome?.server ? "server" : "laptop", b: name, text: ` is offline${tail(paused())}` });
  }
  return out;
}
