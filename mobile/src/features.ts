import type { ClientState, Welcome } from "./client";
import type { Feature, Pane } from "./protocol";

/** The welcome of the machine a pane is on (with several machines, its own), else the primary's. */
export function welcomeFor(state: ClientState, pane?: Pick<Pane, "machine"> | null, machine?: string | null): Welcome | null {
  const id = pane?.machine ?? machine;
  if (id && state.machines.length) return state.machines.find((m) => m.id === id)?.welcome ?? null;
  return state.welcome;
}

/**
 * Whether that machine answers a protocol extension ("Features" in docs/mobile/protocol.md).
 * Older desktops send no list: every extension is off and the phone works as before.
 */
export function has(state: ClientState, feature: Feature, pane?: Pick<Pane, "machine"> | null, machine?: string | null): boolean {
  return !!welcomeFor(state, pane, machine)?.features?.includes(feature);
}
