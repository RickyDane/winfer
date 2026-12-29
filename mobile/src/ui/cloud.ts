// The cloud servers of a paired computer (feature `cloud`): pure. The rules of what's picked are those of the
// computer's own order form (new_server.rs).
import type { CloudOffers, CloudProvider, CloudServer, CloudSize } from "../protocol";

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

export const isGitUrl = (text: string) => /^(https?:\/\/|ssh:\/\/|git:\/\/|git@)\S+$/.test(text.trim());
export const joinPath = (dir: string, name: string) => (dir.endsWith("/") ? dir + name : `${dir}/${name}`);
