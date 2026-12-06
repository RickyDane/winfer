// Downloading a file from the desktop (or a machine paired with it) to the phone: `files.call`
// `download_stat`, then `download_chunk`s of at most 256 KB (a relay frame is 1 MiB, base64'd
// twice), put back together into a Blob and saved through an `<a download>`.
import type { DownloadChunk, DownloadStat } from "./protocol";

/** Standard base64 → bytes. */
export function fromB64(s: string): Uint8Array<ArrayBuffer> {
  const bin = atob(s);
  const out = new Uint8Array(new ArrayBuffer(bin.length));
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

/** Biggest chunk asked for (the desktop caps it there too). */
export const CHUNK = 256 * 1024;

export interface DownloadSource {
  stat(): Promise<DownloadStat>;
  chunk(offset: number, len: number): Promise<DownloadChunk>;
}

export class DownloadCancelled extends Error {
  constructor() {
    super("Download cancelled");
    this.name = "DownloadCancelled";
  }
}

export interface DownloadOptions {
  onProgress?: (received: number, total: number) => void;
  signal?: AbortSignal;
  chunk?: number;
  /** Tries again this many times when a chunk fails (a relay hiccup), then gives up. */
  retries?: number;
}

/** Fetches the whole file in order; throws [`DownloadCancelled`] once `signal` aborts. */
export async function fetchFile(src: DownloadSource, opts: DownloadOptions = {}): Promise<{ blob: Blob; stat: DownloadStat }> {
  const { onProgress, signal, chunk = CHUNK, retries = 2 } = opts;
  const check = () => {
    if (signal?.aborted) throw new DownloadCancelled();
  };
  check();
  const stat = await src.stat();
  check();
  const parts: Uint8Array<ArrayBuffer>[] = [];
  let offset = 0;
  onProgress?.(0, stat.size);
  while (offset < stat.size) {
    check();
    let got: DownloadChunk | null = null;
    for (let attempt = 0; ; attempt++) {
      try {
        got = await src.chunk(offset, Math.min(chunk, CHUNK));
        break;
      } catch (e) {
        check();
        if (attempt >= retries) throw e;
      }
    }
    check();
    if (got.size !== stat.size) throw new Error(`${stat.name} changed while downloading. Try again.`);
    if (got.offset !== offset) throw new Error(`${stat.name}: got the wrong part of the file.`);
    const bytes = fromB64(got.data);
    if (!bytes.length && !got.eof) throw new Error(`${stat.name}: the download stopped early.`);
    parts.push(bytes);
    offset += bytes.length;
    onProgress?.(Math.min(offset, stat.size), stat.size);
    if (got.eof || !bytes.length) break;
  }
  if (offset !== stat.size) throw new Error(`${stat.name} changed while downloading. Try again.`);
  return { blob: new Blob(parts, { type: stat.mime || "application/octet-stream" }), stat };
}

/** How long a saved file's object URL lives (browsers read it asynchronously after the click). */
export const REVOKE_AFTER = 60_000;

/** Saves `blob` as `name` through a temporary `<a download>`; its object URL is revoked after. */
export function saveBlob(blob: Blob, name: string, env: { doc?: Document; url?: Pick<typeof URL, "createObjectURL" | "revokeObjectURL">; later?: (f: () => void, ms: number) => unknown } = {}) {
  const doc = env.doc ?? document;
  const url = env.url ?? URL;
  const later = env.later ?? setTimeout;
  const href = url.createObjectURL(blob);
  const a = doc.createElement("a");
  a.href = href;
  a.download = name;
  a.rel = "noopener";
  a.style.display = "none";
  doc.body.appendChild(a);
  try {
    a.click();
  } finally {
    a.remove();
    later(() => url.revokeObjectURL(href), REVOKE_AFTER);
  }
}

/** How far a download is, 0–1. */
export function progressOf(received: number, total: number): number {
  return total > 0 ? Math.min(1, received / total) : 1;
}
