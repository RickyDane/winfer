import type { Pane, Provider, Workspace } from "../protocol";

/**
 * The agent a new thread starts: always WinferCode where it's installed, whatever the machine's
 * default agent is (its models run on every backend). Without it, the one picked, else the default.
 */
export function startProvider(providers: Provider[], picked: string | null, fallback: string | null | undefined): Provider | null {
  const find = (id: string | null | undefined) => providers.find((p) => p.id === id);
  return find("winfer") ?? find(picked) ?? find(fallback) ?? providers[0] ?? null;
}

/**
 * The project a new thread starts in until one is picked: the one asked for, else one open on an
 * answering machine (the primary's first), any answering one, then whatever is open, then the first.
 */
export function defaultWorkspace(workspaces: Workspace[], wanted: string | null, up: (w: Workspace) => boolean, primary: (w: Workspace) => boolean): Workspace | null {
  return (
    workspaces.find((w) => w.id === wanted) ??
    workspaces.find((w) => w.active && primary(w) && up(w)) ??
    workspaces.find((w) => w.active && up(w)) ??
    workspaces.find(up) ??
    workspaces.find((w) => w.active && primary(w)) ??
    workspaces.find((w) => w.active) ??
    workspaces[0] ??
    null
  );
}

/** Projects by machine for the project sheet, filtered by `q`; this machine (no name) first. */
export function projectGroups(workspaces: Workspace[], q: string, fallbackName: string): { machine: string; id: string | undefined; items: Workspace[] }[] {
  const words = q.toLowerCase().split(/\s+/).filter(Boolean);
  const hit = (w: Workspace) => words.every((x) => `${w.name} ${w.machineName ?? ""}`.toLowerCase().includes(x));
  const groups: { machine: string; id: string | undefined; items: Workspace[] }[] = [];
  for (const w of workspaces.filter(hit)) {
    const name = w.machineName ?? fallbackName;
    let g = groups.find((x) => x.id === w.machine);
    if (!g) groups.push((g = { machine: name, id: w.machine, items: [] }));
    g.items.push(w);
  }
  return groups;
}

/** Each project's threads that aren't archived: how many, and when one last did something. */
export function projectUse(panes: Pick<Pane, "workspaceId" | "archived" | "updatedAt">[]): Map<string, { n: number; at: number }> {
  const use = new Map<string, { n: number; at: number }>();
  for (const p of panes) {
    if (!p.workspaceId || p.archived) continue;
    const u = use.get(p.workspaceId);
    use.set(p.workspaceId, { n: (u?.n ?? 0) + 1, at: Math.max(u?.at ?? 0, p.updatedAt) });
  }
  return use;
}

/** Projects by when a thread last ran there, newest first; those without threads keep their order after them. */
export const byLastUse = (list: Workspace[], use: Map<string, { at: number }>): Workspace[] =>
  [...list].sort((a, b) => (use.get(b.id)?.at ?? 0) - (use.get(a.id)?.at ?? 0));

/** The effort a new thread starts with: the one picked if the model takes it, else the default. */
export function startEffort(picked: string | null, efforts: string[], fallback: string | null): string {
  if (picked && efforts.includes(picked)) return picked;
  if (fallback && efforts.includes(fallback)) return fallback;
  return "default";
}
