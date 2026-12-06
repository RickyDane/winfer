// Pure helpers for the phone's Files browser: paths (POSIX or Windows, for paired machines),
// breadcrumbs, filtering, sorting, icons and sizes.
import type { FileEntry } from "../protocol";
import type { IconName } from "./common";

export const sepOf = (p: string) => (p.includes("\\") && !p.includes("/") ? "\\" : "/");
const trim = (p: string) => (/^([a-zA-Z]:)?[\\/]+$/.test(p) ? p : p.replace(/[\\/]+$/, ""));
export const baseName = (p: string) => trim(p).split(/[\\/]/).pop() || p;
export function parentOf(p: string): string {
  const t = trim(p);
  const i = Math.max(t.lastIndexOf("/"), t.lastIndexOf("\\"));
  if (i < 0) return t;
  if (i === 0) return t[0];
  if (i === 2 && t[1] === ":") return t.slice(0, 3);
  return t.slice(0, i);
}
export const joinPath = (dir: string, name: string) => (/[\\/]$/.test(dir) ? `${dir}${name}` : `${dir}${sepOf(dir)}${name}`);
export const samePath = (a: string, b: string) => trim(a) === trim(b);
/** `path` from `root`, or as is outside it. */
export function relativeTo(path: string, root: string): string {
  const r = trim(root);
  if (!r) return path;
  const p = trim(path);
  if (p === r) return "";
  return p.startsWith(r + sepOf(r)) || p.startsWith(r + "/") ? p.slice(r.length + 1) : path;
}

export interface Crumb {
  label: string;
  path: string;
}

/** The breadcrumb from the workspace's folder (`rootName`) down to `dir`. */
export function crumbs(dir: string, root: string, rootName: string): Crumb[] {
  const rel = relativeTo(dir, root);
  const outside = rel === dir && !samePath(dir, root);
  const start: Crumb = outside ? { label: sepOf(dir), path: sepOf(dir) } : { label: rootName || baseName(root), path: trim(root) };
  const out = [start];
  let at = start.path;
  for (const seg of rel.split(/[\\/]/).filter(Boolean)) {
    at = joinPath(at, seg);
    out.push({ label: seg, path: at });
  }
  return out;
}

export type SortKey = "name" | "modified" | "size";
export const SORTS: { value: SortKey; label: string }[] = [
  { value: "name", label: "Name" },
  { value: "modified", label: "Modified" },
  { value: "size", label: "Size" },
];

const byName = (a: FileEntry, b: FileEntry) => a.name.localeCompare(b.name, undefined, { numeric: true, sensitivity: "base" });

/** Folders first; then by name (A–Z), newest first or largest first; ties by name. */
export function sortEntries(entries: FileEntry[], key: SortKey): FileEntry[] {
  return [...entries].sort((a, b) => {
    if (a.dir !== b.dir) return a.dir ? -1 : 1;
    if (key === "modified") return (b.modified ?? 0) - (a.modified ?? 0) || byName(a, b);
    if (key === "size" && !a.dir) return b.size - a.size || byName(a, b);
    return byName(a, b);
  });
}

export const isHidden = (name: string) => name.startsWith(".");

/** What the folder shows: matching `filter` (any part of the name, any case), dotfiles only with `hidden`. */
export function visibleEntries(entries: FileEntry[], opts: { filter?: string; hidden?: boolean; sort?: SortKey }): FileEntry[] {
  const q = (opts.filter ?? "").trim().toLowerCase();
  const kept = entries.filter((e) => (opts.hidden || !isHidden(e.name)) && (!q || e.name.toLowerCase().includes(q)));
  return sortEntries(kept, opts.sort ?? "name");
}

const EXT_ICON: [IconName, string[]][] = [
  ["fileImage", ["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "ico", "heic", "tiff", "avif"]],
  ["fileVideo", ["mp4", "mov", "m4v", "webm", "mkv", "avi"]],
  ["fileAudio", ["mp3", "wav", "m4a", "flac", "ogg", "aac"]],
  ["fileArchive", ["zip", "gz", "tgz", "tar", "rar", "7z", "xz", "bz2", "dmg", "iso"]],
  ["fileSheet", ["csv", "tsv", "xls", "xlsx", "numbers"]],
  ["fileJson", ["json", "jsonc", "json5", "toml", "yaml", "yml", "lock"]],
  ["fileShell", ["sh", "bash", "zsh", "fish", "ps1", "bat"]],
  ["fileCode", ["rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "py", "go", "c", "h", "cpp", "hpp", "cs", "java", "kt", "swift", "rb", "php", "html", "css", "scss", "vue", "svelte", "sql", "lua", "zig"]],
];

export function fileIcon(name: string, dir = false, git = false): IconName {
  if (dir) return git ? "folderGit" : "folder";
  const ext = name.includes(".") ? name.split(".").pop()!.toLowerCase() : "";
  return EXT_ICON.find(([, exts]) => exts.includes(ext))?.[0] ?? "file";
}

export const formatSize = (n: number) => (n < 1024 ? `${n} B` : n < 1 << 20 ? `${(n / 1024).toFixed(n < 10240 ? 1 : 0)} KB` : n < 1 << 30 ? `${(n / (1 << 20)).toFixed(1)} MB` : `${(n / (1 << 30)).toFixed(2)} GB`);

const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const pad = (n: number) => String(n).padStart(2, "0");
/** "14:05" today, "Mar 3" this year, "2024-03-03" before. */
export function formatDate(ms: number | null | undefined, now = Date.now()): string {
  if (!ms) return "";
  const d = new Date(ms);
  const n = new Date(now);
  if (d.toDateString() === n.toDateString()) return `${pad(d.getHours())}:${pad(d.getMinutes())}`;
  if (d.getFullYear() === n.getFullYear()) return `${MONTHS[d.getMonth()]} ${d.getDate()}`;
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}`;
}

/** The line under an entry's name. */
export const entryMeta = (e: FileEntry, now = Date.now()) => [e.dir ? "" : formatSize(e.size), formatDate(e.modified, now)].filter(Boolean).join(" · ");
