// The cloud servers of a paired computer (feature `cloud`): pure. The rules of what's picked are those of the
// computer's own order form (new_server.rs).
import type { CloudData, CloudOffers, CloudProvider, CloudServer, CloudSize } from "../protocol";

/** So many sizes are shown at first. */
const FEW = 3;

export function money(currency: string, amount: number, digits = 2): string {
  const n = amount.toFixed(digits);
  return currency === "EUR" ? `€${n}` : currency === "USD" ? `$${n}` : `${n} ${currency}`;
}

/** "$40/month", "Free", or empty when nobody knows. */
export const monthly = (price: string, free: boolean) => (free ? "Free" : price && `${price.replace(/\.00$/, "")}/month`);

/** "1:07" */
export const clock = (ms: number) => `${Math.floor(ms / 60_000)}:${String(Math.floor(ms / 1000) % 60).padStart(2, "0")}`;

/** The sizes to be had at a place, cheapest first, as the computer lists them. */
export const sizesAt = (o: CloudOffers, place: string) => o.sizes.filter((s) => s.prices[place]);

/** The cheapest with room for agents, and the chosen one. */
export function few(there: CloudSize[], chosen: string): CloudSize[] {
  const roomy = there.filter((s) => s.memory >= 4).slice(0, FEW);
  const out = roomy.length ? roomy : there.slice(0, FEW);
  const at = there.find((s) => s.id === chosen);
  return at && !out.includes(at) ? [...out, at] : out;
}

/** The size at another place: the same, or the cheapest there with room for agents. */
export function sizeAt(o: CloudOffers, place: string, size: string): string {
  const there = sizesAt(o, place);
  if (there.some((s) => s.id === size)) return size;
  const cheapest = (all: CloudSize[]) => [...all].sort((a, b) => a.prices[place][0] - b.prices[place][0])[0];
  return (cheapest(there.filter((s) => s.memory >= 4)) ?? cheapest(there))?.id ?? size;
}

export const specOf = (s: CloudSize) => `${s.cores} cores · ${s.memory} GB · ${s.disk} GB disk${s.arm ? " · ARM" : ""}`;

export const busy = (s: CloudServer) => s.is === "making" || s.is === "waking" || s.is === "deleting";

/** Something changes there by itself: it's asked more often. */
export const moving = (p: CloudProvider) => p.loading || p.connecting || p.servers.some(busy);

/** What the list of integrations says about a provider. */
export function summary(p: CloudProvider): string {
  if (p.connecting) return "Connecting…";
  if (!p.connected) return "Not connected";
  if (p.error) return "Couldn't be asked";
  const now = p.servers.find(busy);
  if (now) return `${now.name}: ${now.words.toLowerCase()}`;
  if (!p.asked) return "Asking for your servers…";
  const n = p.servers.length;
  return n === 0 ? "No servers" : n === 1 ? "1 server" : `${n} servers`;
}

/** Computers that WinferConnect links, directly or through one another, together; the order stays. */
export function linkedGroups<T>(hosts: T[], dataOf: (h: T) => CloudData | null | undefined): T[][] {
  const linked = (a: T, b: T) => {
    const [x, y] = [dataOf(a), dataOf(b)];
    return !!x?.on && !!y?.on && (!!(y.id && x.linked?.includes(y.id)) || !!(x.id && y.linked?.includes(x.id)));
  };
  let groups: T[][] = [];
  for (const h of hosts) {
    const joins = groups.filter((g) => g.some((o) => linked(o, h)));
    const one = [...joins.flat(), h];
    groups = joins.length ? groups.flatMap((g) => (g === joins[0] ? [one] : joins.includes(g) ? [] : [g])) : [...groups, one];
  }
  return groups;
}

/** A provider's servers as several computers list them, each once: from the one that made it, if that can be reached. */
export function mergedServers<T extends { up: boolean }>(at: { host: T; p: CloudProvider }[]): { host: T; s: CloudServer }[] {
  const rank = (x: { host: T; s: CloudServer }) => (x.host.up ? 2 : 0) + (x.s.linked ? 0 : 1);
  const all = new Map<unknown, { host: T; s: CloudServer }>();
  for (const { host, p } of at)
    for (const s of p.servers) {
      // (One the provider has no id for yet is only the computer's that ordered it.)
      const key = s.server ?? s;
      const was = all.get(key);
      if (!was || rank({ host, s }) > rank(was)) all.set(key, { host, s });
    }
  return [...all.values()];
}

/** One provider's row for several computers. */
export function mergedProvider(at: { host: { up: boolean }; p: CloudProvider }[]): CloudProvider {
  const on = at.filter((x) => x.p.connected);
  return {
    ...(on[0] ?? at[0]).p,
    connected: on.length > 0,
    connecting: at.some((x) => x.p.connecting),
    error: on.find((x) => x.p.error)?.p.error ?? null,
    asked: on.every((x) => x.p.asked),
    servers: mergedServers(on).map((x) => x.s),
  };
}

export const isGitUrl = (text: string) => /^(https?:\/\/|ssh:\/\/|git:\/\/|git@)\S+$/.test(text.trim());
export const joinPath = (dir: string, name: string) => (dir.endsWith("/") ? dir + name : `${dir}/${name}`);
