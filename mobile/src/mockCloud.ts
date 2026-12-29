// The demo machine's cloud servers (`?mock`): Vultr with a server in every state, Hetzner not connected,
// instabox on its free plan.
import type { CloudData, CloudOffers, CloudProvider, CloudServer, CloudStep, PhoneMsg } from "./protocol";

const LOGINS = ["Claude: Personal", "Claude: Work", "Codex: Default", "Git: github.com as ann"];
const STEPS = [["Order placed", "Ordering the server"], ["Server started", "Waiting for the server to start"], ["WinferOS put on it", "Putting WinferOS on it"], ["Paired with this winfer", "Pairing it with winfer"], ["Sign-ins sent", "Sending your sign-ins"]];
const STEP_MS = 3_000;

type Made = CloudServer & { began?: number };
type Shop = Omit<CloudProvider, "servers" | "canLeave"> & { servers: Made[] };

const PLACES = [["ams", "Amsterdam"], ["fra", "Frankfurt"], ["sgp", "Singapore"], ["ewr", "New Jersey"]].map(([id, label]) => ({ id, label }));
const SIZES = [[1, 2, 55, 10], [2, 4, 80, 20], [4, 8, 160, 40], [6, 16, 320, 80], [8, 32, 640, 160], [16, 64, 1280, 320]].map(([cores, memory, disk, price]) => ({
  id: `vc2-${cores}c-${memory}gb`, cores, memory, disk, arm: false,
  prices: Object.fromEntries(PLACES.filter((l) => l.id !== "sgp" || memory !== 4).map((l) => [l.id, [price, price / 730] as [number, number]])),
}));

const server = (name: string, over: Partial<Made> = {}): Made => ({
  name, server: `id-${name}`, is: "ready", words: "Ready", why: null, there: true, place: "Frankfurt", size: "4 cores · 8 GB · 160 GB disk", price: "$40.00", free: false,
  billed: "Billed to your Vultr account, from the order until you delete it.", channel: "nebula", linked: null, ssh: `ssh -i ~/.winfer/cloud/key root@203.0.113.7`, setup: null, trouble: null, left: null, pauses: null,
  updates: "Brings the newest WinferOS and sends your sign-ins again. Work there stays.", up: true, phones: [], failed: null,
  deletes: "Vultr deletes it with everything on it, and it stops costing money. Work there that wasn't pushed is lost. This can't be undone.", ...over,
});
const steps = (at: number, failed = false): CloudStep[] =>
  STEPS.map(([done, doing], i) => ({ text: i < at ? done : doing, is: i < at ? "done" : i > at ? "next" : failed ? "failed" : "now", more: null, took: i <= at ? (i < at ? STEP_MS : 1_000) : null }));
const setup = (at: number, failed = false) => ({ id: "s1", steps: steps(at, failed), took: at * STEP_MS + 1_000, logins: LOGINS, os: "2.1-5", update: false, ready: at >= STEPS.length });

export class MockCloud {
  private shops: Shop[];

  constructor(private id = "Mock desktop") {
    const shop = (id: string, name: string, servers: Made[] | null, over: Partial<Shop> = {}): Shop => ({
      id, name, connected: !!servers, connecting: false, loading: false, problem: null, secrets: servers ? [] : [`${id.toUpperCase()}_API_KEY`], console: "https://example.com", limit: 3, most: 20, asked: !!servers, error: null, image: null,
      keyHint: `Make one in ${name}'s console, with permission to read and write.`, usually: "3 minutes",
      hint: "The ones winfer made, and paired machines from this account. They cost money until you delete them, also when they're off.", servers: servers ?? [], ...over,
    });
    this.shops = [
      shop("hetzner", "Hetzner", null),
      shop("vultr", "Vultr", [
        server("agents", { setup: setup(STEPS.length) }),
        server("broken", { is: "failed", words: "Not ready", why: "The download of WinferOS stopped: connection reset.", setup: setup(2, true), up: false, ssh: null, left: "The server is there and costs money until you delete it. Setting it up again goes on where it stopped." }),
        server("nightly (81c2)", { linked: "It's here because it's paired with this winfer and in your Vultr account. This winfer didn't make it. Unpaired, it leaves this list.", channel: null, price: "", billed: null, size: "vc2-2c-4gb", place: "fra", ssh: null, trouble: { text: "Not all sign-ins arrived. Codex: Default didn't answer.", again: "s2" } }),
      ], { image: "WinferOS 2.1-5 is there." }),
      shop("instabox", "instabox", [server("sleepy", { is: "paused", words: "Paused", place: null, size: "2 cores · 4 GB · 20 GB disk", price: "free", free: true, billed: "On your instabox plan.", up: false, pauses: "After 30 idle minutes, and after 2 to 8 hours of running. It's offline then until you wake it." })], { usually: "a minute and a half" }),
    ];
  }

  private data(): CloudData {
    for (const p of this.shops)
      for (const s of p.servers) {
        if (s.is !== "making" || !s.began) continue;
        const ms = Date.now() - s.began;
        const at = Math.floor(ms / STEP_MS);
        Object.assign(s, at >= STEPS.length ? { is: "ready", words: "Ready", up: true, setup: { ...setup(STEPS.length), took: STEPS.length * STEP_MS } } : { setup: { ...setup(at), took: ms } });
      }
    return { on: true, id: this.id, linked: ["Mock desktop", "Mock server 1", "Mock server 2"].filter((x) => x !== this.id), providers: this.shops.map((p) => ({ ...p, canLeave: p.servers.every((s) => s.linked), servers: p.servers.map((s) => ({ ...s })) })) };
  }

  private offers(p: Shop): CloudOffers {
    const free = p.id === "instabox";
    return {
      name: "agents-2", size: free ? "2x4" : SIZES[1].id, place: free ? "auto" : "ams", problem: null,
      places: free ? [{ id: "auto", label: "Chosen by instabox" }] : PLACES,
      sizes: free ? [{ id: "2x4", cores: 2, memory: 4, disk: 20, arm: false, prices: { auto: [0, 0] } }] : SIZES,
      currency: "USD", taxed: false, pauses: free ? "always" : "never", pausing: ["After 30 idle minutes. It costs next to nothing then, and is offline until you wake it.", "After 30 idle minutes, and after 2 to 8 hours of running. It's offline then until you wake it."],
      systems: [{ channel: "stable", version: "2.0", noImage: true }, { channel: "nebula", version: "2.1-5", noImage: false }], channel: "nebula", made: "full custom image",
      billed: [`Billed to your ${p.name} account, from the order until you delete it.`, "On your instabox plan."], logins: LOGINS,
    };
  }

  handle(msg: Extract<PhoneMsg, { t: "cloud.call" }>): { value?: unknown; error?: string } {
    if (msg.op === "get") {
      const data = this.data();
      return { value: { ...data, looked: data.providers.find((x) => x.id === msg.provider)?.servers.find((x) => x.name === msg.name) ?? null } };
    }
    const p = this.shops.find((x) => x.id === msg.provider);
    if (!p) return { error: "winfer doesn't know that provider." };
    const s = p.servers.find((x) => x.name === msg.name);
    const make = (x: Made, update: boolean) => Object.assign(x, { is: "making", words: update ? "Being updated" : "Being set up", began: Date.now(), setup: { ...setup(0), update } });
    switch (msg.op) {
      case "connect":
        if (msg.key === "wrong") return { error: `${p.name} doesn't know that key.` };
        Object.assign(p, { connected: true, asked: true });
        return { value: null };
      case "disconnect":
        Object.assign(p, { connected: false, servers: [] });
        return { value: null };
      case "limit":
        p.limit = msg.n as number;
        return { value: p.limit };
      case "offers":
        return { value: this.offers(p) };
      case "order": {
        if (s) return { error: `There's a machine named ${msg.name} already.` };
        const size = this.offers(p).sizes.find((x) => x.id === msg.size)!;
        const fresh = server(String(msg.name), { up: false, price: `$${(msg.monthly as number).toFixed(2)}`, free: msg.monthly === 0, size: `${size.cores} cores · ${size.memory} GB · ${size.disk} GB disk` });
        make(fresh, false);
        p.servers.push(fresh);
        return { value: { name: fresh.name } };
      }
      case "folders": {
        const path = String(msg.path ?? "~");
        if (path === "~") return { value: { path, parent: "/root", dirs: [{ name: "api", git: true }, { name: "notes", git: false }, { name: "website", git: true }] } };
        return { value: { path, parent: path.slice(0, path.lastIndexOf("/")) || "~", dirs: [] } };
      }
      case "open":
        return { value: { workspace: "w9", name: String(msg.path).split("/").pop() } };
      case "clone":
        return String(msg.url).includes("private") ? { error: "Permission denied (publickey)." } : { value: { workspace: "w9", name: "cloned", path: "~/cloned" } };
      case "key":
        return { value: { key: "ssh-ed25519 AAAA… agents" } };
      case "pair":
        return { error: "The demo has no server to pair with." };
    }
    if (!s) return { error: `There's no server named ${msg.name} at ${p.name} anymore.` };
    switch (msg.op) {
      case "quote":
        return { value: { about: `${s.name} gets the newest WinferOS; work there stays.`, update: s.is !== "failed", logins: LOGINS } };
      case "setup":
        make(s, s.is !== "failed");
        return { value: null };
      case "logins":
        s.trouble = null;
        return { value: null };
      case "wake":
        Object.assign(s, { is: "waking", words: "Waking up…" });
        setTimeout(() => Object.assign(s, { is: "ready", words: "Ready", up: true }), 3_000);
        return { value: null };
      case "delete":
        Object.assign(s, { is: "deleting", words: "Deleting…" });
        setTimeout(() => (p.servers = p.servers.filter((x) => x !== s)), 3_000);
        return { value: null };
    }
    return { error: "The demo can't do that." };
  }
}
