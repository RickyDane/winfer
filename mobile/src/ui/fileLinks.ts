import { createContext } from "react";
import { besideFile } from "./pictures";

// Links in markdown that point at files on the thread's machine, resolved like the desktop's
// viewer does (`link_target` in ui/viewer.rs): they open in the phone's file viewer.

/** What a link in the text around here opens; null where files can't be opened. */
export interface OpenFiles {
  /** A file whose folder relative links start from; null: only absolute ones. */
  beside: string | null;
  /** The hash path of the file's screen. */
  route: (path: string) => string;
  /** Opens it in place instead of going to `route`. */
  open?: (path: string) => void;
}
export const FileLinks = createContext<OpenFiles | null>(null);

export const fileRoute = (workspaceId: string, path: string) => `/panel/files/${encodeURIComponent(workspaceId)}/${encodeURIComponent(path)}`;

export const isPdf = (path: string) => /[^\\/]\.pdf$/i.test(path);

/** `:12`, `:12:5`, `:12-30`, `#L12`, `#L12-L30` after a file's name. */
const LINE = /(?:#L\d+(?:C\d+)?(?:-L?\d+(?:C\d+)?)?|:\d+(?:[:-]\d+)?)$/;
const isAbsolute = (path: string) => /^([\\/]|~\/|[a-z]:[\\/])/i.test(path);

/** The file a link points at; null for web links, in-page anchors and what can't be resolved. */
export function fileTarget(href: string, beside: string | null): string | null {
  const file = /^file:\/\//i.test(href);
  if (!file && (/^(#|\/\/)/.test(href) || /^[a-z][a-z0-9+-]+:(?!\d)/i.test(href))) return null;
  const raw = href.replace(/^file:\/\/(localhost(?=\/))?/i, "").replace(LINE, "").replace(/[?#].*$/, "");
  if (!raw || (!isAbsolute(raw) && !beside)) return null;
  return besideFile(beside ?? "", raw).replace(/^\/([a-z]:[\\/])/i, "$1");
}

/** An inline code token naming a PDF (`out/report.pdf`), which agents rarely make a link. */
export function codeTarget(token: string, beside: string | null): string | null {
  if (!isPdf(token) || /[\n*?{}<>|$"`#%]/.test(token) || (/\s/.test(token) && !/^(~?\/|[a-z]:[\\/])/i.test(token))) return null;
  return fileTarget(token, beside);
}

/** Wraps link destinations with spaces (`[a](/My Files/a.pdf)`) in `<…>`, so markdown reads them as links; fenced code stays. */
export function fixDestinations(text: string): string {
  if (!text.includes("](")) return text;
  let fenced = false;
  return text
    .split("\n")
    .map((line) => {
      if (/^\s*(```|~~~)/.test(line)) fenced = !fenced;
      return fenced ? line : line.replace(/\]\(((?:[^()<>"']|\([^()<>"']*\))+)\)/g, (all, dest: string) => (/\S\s+\S/.test(dest) ? `](<${dest.trim()}>)` : all));
    })
    .join("\n");
}
