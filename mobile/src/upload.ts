import { b64Encode } from "./b64";
import type { DesktopMsg, PhoneMsg, UploadedFile } from "./protocol";

/** Biggest file the phone sends (src-tauri/src/uploads.rs `MAX_FILE`). */
export const MAX_FILE = 100 * 1024 * 1024;
/**
 * Bytes per `upload` request: base64'd in the JSON, sealed and base64url'd again, a frame stays
 * well under the relay's 1 MiB.
 */
export const CHUNK = 384 * 1024;

/** "2.4 MB", "830 KB". */
export function fileSize(n: number): string {
  if (n >= 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`;
  return `${Math.max(1, Math.round(n / 1024))} KB`;
}

/** What says which machine an upload goes to: a thread there, or a project a thread is about to start in. */
export type UploadTarget = { paneId: string } | { workspaceId: string };

const mb = (n: number) => Math.ceil(n / 1024 / 1024);

/** "Spec.zip is too big to send (120 MB; the limit is 100 MB)." — or null when it fits. */
export function tooBig(file: { name: string; size: number }): string | null {
  return file.size > MAX_FILE ? `${file.name} is too big to send (${mb(file.size)} MB; the limit is ${mb(MAX_FILE)} MB).` : null;
}

function newKey(): string {
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  return Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
}

/** A machine from before uploads answers `upload` with "unknown request upload". */
export function uploadError(error: unknown, machine = "This machine"): Error {
  const text = error instanceof Error ? error.message : String(error);
  if (/unknown request|that agent is gone/i.test(text)) return new Error(`${machine} needs a newer winfer to receive files. Update it, then send again.`);
  return error instanceof Error ? error : new Error(text);
}

/**
 * Sends `files` to the machine `to` is on, a chunk at a time; returns what `send` and `pane.new`
 * name them by. Every file is checked before any goes, so a message goes with all its files or none.
 */
export async function uploadFiles(
  request: (msg: PhoneMsg) => Promise<DesktopMsg>,
  to: UploadTarget,
  files: File[],
  onProgress?: (sent: number, total: number) => void,
  machine?: string,
): Promise<UploadedFile[]> {
  for (const f of files) {
    const big = tooBig(f);
    if (big) throw new Error(big);
  }
  const total = files.reduce((n, f) => n + f.size, 0);
  let sent = 0;
  onProgress?.(0, total);
  const out: UploadedFile[] = [];
  for (const file of files) {
    const key = newKey();
    let offset = 0;
    do {
      const end = Math.min(offset + CHUNK, file.size);
      const bytes = new Uint8Array(await file.slice(offset, end).arrayBuffer());
      const last = end === file.size;
      try {
        await request({ t: "upload", ...to, key, name: file.name, offset, size: file.size, data: b64Encode(bytes), last });
      } catch (e) {
        throw uploadError(e, machine);
      }
      sent += end - offset;
      offset = end;
      onProgress?.(sent, total);
    } while (offset < file.size);
    out.push({ key, name: file.name });
  }
  return out;
}

/** The text a message with files shows until the desktop's transcript has it. */
export function shownText(text: string, files: { name: string }[]): string {
  return [text, ...files.map((f) => `[File: ${f.name}]`)].filter(Boolean).join("\n");
}
