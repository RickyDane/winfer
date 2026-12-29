// Screens and their hash paths: pure, so tests run without a DOM.
export type Route =
  | { name: "threads" }
  // A computer's Home orchestrator; `id`: that one's pane, else the one picked last.
  | { name: "home"; id?: string }
  | { name: "start"; workspaceId: string | null }
  | { name: "overview" }
  | { name: "settings"; page: "main" | "notifications" | "machines" }
  | { name: "machine"; id: string }
  // A machine connected to a paired one through WinferConnect.
  | { name: "connected"; id: string }
  // A computer's integrations (`machine` null: all computers'), one provider there, and below it a server or the order form.
  | { name: "cloud"; machine: string | null; provider?: string; page?: "new" | "connect"; server?: string }
  | { name: "pane"; id: string }
  | { name: "task"; id: string; paneId?: string }
  | { name: "project"; workspaceId: string }
  | { name: "usage" }
  // `id` "phone": the recording running on this phone.
  | { name: "transcripts"; machine: string | null; id?: string }
  | { name: "pair"; step: "welcome" | "paste" }
  | { name: "browser"; workspaceId: string }
  | { name: "android"; workspaceId: string | null }
  | { name: "terminal"; workspaceId: string; paneId: string }
  | { name: "files"; workspaceId: string; path?: string }
  | { name: "changes"; paneId: string; path?: string };

const dec = decodeURIComponent;

/** `#/…` → a screen. Old links (`#/new`, `#/panel`) land on their new places. */
export function parseRoute(hash: string): Route {
  const h = hash.replace(/^#/, "");
  const home = h.match(/^\/home(?:\/(.+))?$/);
  if (home) return { name: "home", id: home[1] ? dec(home[1]) : undefined };
  const changes = h.match(/^\/changes\/([^/]+)(?:\/(.+))?$/);
  if (changes) return { name: "changes", paneId: dec(changes[1]), path: changes[2] ? dec(changes[2]) : undefined };
  const pane = h.match(/^\/pane\/(.+)$/);
  if (pane) return { name: "pane", id: dec(pane[1]) };
  const task = h.match(/^\/task\/([^/]+)(?:\/(.+))?$/);
  if (task) return { name: "task", id: dec(task[1]), paneId: task[2] ? dec(task[2]) : undefined };
  const fresh = h.match(/^\/(?:new|start)(?:\/(.+))?$/);
  if (fresh) return { name: "start", workspaceId: fresh[1] ? dec(fresh[1]) : null };
  if (h === "/overview" || h === "/panel") return { name: "overview" };
  const project = h.match(/^\/project\/(.+)$/);
  if (project) return { name: "project", workspaceId: dec(project[1]) };
  if (h === "/usage") return { name: "usage" };
  const said = h.match(/^\/transcripts(?:\/([^/]+)(?:\/([^/]+))?)?$/);
  if (said) return { name: "transcripts", machine: said[1] ? dec(said[1]) : null, id: said[2] ? dec(said[2]) : undefined };
  const android = h.match(/^\/panel\/android(?:\/([^/]+))?$/);
  if (android) return { name: "android", workspaceId: android[1] ? dec(android[1]) : null };
  const file = h.match(/^\/panel\/files\/([^/]+)\/(.+)$/);
  if (file) return { name: "files", workspaceId: dec(file[1]), path: dec(file[2]) };
  const mod = h.match(/^\/panel\/(browser|files)\/([^/]+)$/);
  if (mod) return { name: mod[1] as "browser" | "files", workspaceId: dec(mod[2]) };
  const term = h.match(/^\/panel\/terminal\/([^/]+)\/(.+)$/);
  if (term) return { name: "terminal", workspaceId: dec(term[1]), paneId: dec(term[2]) };
  if (h === "/settings") return { name: "settings", page: "main" };
  if (h === "/settings/notifications") return { name: "settings", page: "notifications" };
  if (h === "/settings/machines") return { name: "settings", page: "machines" };
  const machine = h.match(/^\/settings\/machine\/(.+)$/);
  if (machine) return { name: "machine", id: dec(machine[1]) };
  const connected = h.match(/^\/settings\/connected\/(.+)$/);
  if (connected) return { name: "connected", id: dec(connected[1]) };
  const cloud = h.match(/^\/settings\/integrations(?:\/([^/]+)\/([^/]+)(?:\/(new|connect)|\/server\/(.+))?)?$/);
  if (cloud) return { name: "cloud", machine: cloud[1] ? dec(cloud[1]) : null, provider: cloud[2] && dec(cloud[2]), page: (cloud[3] as "new" | "connect" | undefined) ?? undefined, server: cloud[4] && dec(cloud[4]) };
  if (h === "/pair") return { name: "pair", step: "welcome" };
  if (h === "/pair/paste") return { name: "pair", step: "paste" };
  return { name: "threads" };
}

/** The five bottom tabs, in order; each screen belongs to one (the tab bar shows on the tabs themselves). */
export type Tab = "start" | "home" | "threads" | "overview" | "settings";
export const TABS: Tab[] = ["start", "home", "threads", "overview", "settings"];
export const TAB_PATH: Record<Tab, string> = { start: "/start", home: "/home", threads: "/", overview: "/overview", settings: "/settings" };
/** The tab a route shows its bar for (only top-level screens), else null. */
export function tabOf(r: Route): Tab | null {
  if (r.name === "home" || r.name === "threads" || r.name === "overview") return r.name;
  if (r.name === "start") return "start";
  if (r.name === "settings" && r.page === "main") return "settings";
  return null;
}

// One hash listener for the app; screen changes run inside a view transition so the old screen
// slides out: deeper screens push in from the right, tabs cross-fade.
export const DEPTH: Record<Route["name"], number> = {
  threads: 0, home: 0, start: 0, overview: 0, settings: 0, pair: 0,
  pane: 1, task: 1, project: 1, usage: 1, transcripts: 1, machine: 2, connected: 1, cloud: 1,
  browser: 2, android: 2, terminal: 2, files: 2, changes: 2,
};
export const depthOf = (r: Route) => DEPTH[r.name] + (r.name === "settings" && r.page !== "main" ? 1 : 0) + (r.name === "cloud" ? (r.provider ? 1 : 0) + (r.page || r.server ? 1 : 0) : 0) + ((r.name === "changes" && r.path) || (r.name === "transcripts" && r.id) ? 1 : 0);
/** Pure: the trail after moving to `next` (a step back pops, anything else pushes). */
export function stepTrail(t: string[], next: string): string[] {
  if (t.length > 1 && t[t.length - 2] === next) return t.slice(0, -1);
  if (t[t.length - 1] === next) return t;
  return [...t, next].slice(-50);
}

