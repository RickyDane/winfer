import { describe, expect, it, vi } from "vitest";
import { CHUNK, DownloadCancelled, REVOKE_AFTER, fetchFile, progressOf, saveBlob, type DownloadSource } from "./download";
import { b64Encode } from "./b64";
import { MockPanel } from "./mockPanel";
import type { DownloadChunk, DownloadStat } from "./protocol";

/** A file served like the desktop: chunks capped at CHUNK. */
function source(bytes: Uint8Array, opts: { failAt?: number[]; mime?: string; changeAt?: number } = {}): DownloadSource & { asked: [number, number][] } {
  const fails = [...(opts.failAt ?? [])];
  const asked: [number, number][] = [];
  return {
    asked,
    stat: async (): Promise<DownloadStat> => ({ name: "data.bin", size: bytes.length, mime: opts.mime ?? "application/octet-stream" }),
    chunk: async (offset, len): Promise<DownloadChunk> => {
      asked.push([offset, len]);
      const i = fails.indexOf(offset);
      if (i >= 0) {
        fails.splice(i, 1);
        throw new Error("relay hiccup");
      }
      const size = opts.changeAt !== undefined && offset >= opts.changeAt ? bytes.length + 1 : bytes.length;
      const part = bytes.subarray(offset, offset + Math.min(len, CHUNK));
      return { data: b64Encode(part), offset, size, eof: offset + part.length >= bytes.length };
    },
  };
}

const sample = (n: number) => Uint8Array.from({ length: n }, (_, i) => (i * 7) % 256);
const bytesOf = async (b: Blob) => new Uint8Array(await b.arrayBuffer());

describe("downloading files", () => {
  it("puts chunks back together in order, with progress", async () => {
    const bytes = sample(CHUNK * 2 + 1234);
    const src = source(bytes, { mime: "video/mp4" });
    const progress: [number, number][] = [];
    const { blob, stat } = await fetchFile(src, { onProgress: (r, t) => progress.push([r, t]) });
    expect(await bytesOf(blob)).toEqual(bytes);
    expect(blob.type).toBe("video/mp4");
    expect(stat.name).toBe("data.bin");
    expect(src.asked.map(([o]) => o)).toEqual([0, CHUNK, CHUNK * 2]);
    expect(src.asked.every(([, len]) => len <= CHUNK)).toBe(true);
    expect(progress).toEqual([[0, bytes.length], [CHUNK, bytes.length], [CHUNK * 2, bytes.length], [bytes.length, bytes.length]]);
  });

  it("never asks for more than a chunk, even when told to", async () => {
    const src = source(sample(CHUNK + 5));
    await fetchFile(src, { chunk: CHUNK * 8 });
    expect(src.asked).toEqual([[0, CHUNK], [CHUNK, CHUNK]]);
  });

  it("handles empty files", async () => {
    const src = source(new Uint8Array());
    const { blob } = await fetchFile(src);
    expect(blob.size).toBe(0);
    expect(src.asked).toEqual([]);
  });

  it("retries a failed chunk, then gives up with its error", async () => {
    const bytes = sample(CHUNK + 10);
    expect(await bytesOf((await fetchFile(source(bytes, { failAt: [CHUNK] }))).blob)).toEqual(bytes);
    await expect(fetchFile(source(bytes, { failAt: [CHUNK, CHUNK, CHUNK] }))).rejects.toThrow("relay hiccup");
  });

  it("stops when the file changes underneath", async () => {
    await expect(fetchFile(source(sample(CHUNK * 2), { changeAt: CHUNK }))).rejects.toThrow("changed while downloading");
  });

  it("cancels between chunks", async () => {
    const ctl = new AbortController();
    const src = source(sample(CHUNK * 3));
    const run = fetchFile(src, { signal: ctl.signal, onProgress: (r) => r >= CHUNK && ctl.abort() });
    await expect(run).rejects.toBeInstanceOf(DownloadCancelled);
    expect(src.asked.length).toBe(1);
    const pre = new AbortController();
    pre.abort();
    await expect(fetchFile(src, { signal: pre.signal })).rejects.toBeInstanceOf(DownloadCancelled);
  });

  it("passes the desktop's refusal through", async () => {
    const src: DownloadSource = { stat: () => Promise.reject(new Error("That file isn't in a workspace.")), chunk: vi.fn() };
    await expect(fetchFile(src)).rejects.toThrow("That file isn't in a workspace.");
    expect(src.chunk).not.toHaveBeenCalled();
  });

  it("saves through an <a download> and revokes the URL after", () => {
    const clicked: { href: string; download: string }[] = [];
    const a = { href: "", download: "", rel: "", style: {} as Record<string, string>, click() { clicked.push({ href: this.href, download: this.download }); }, remove: vi.fn() };
    const doc = { createElement: () => a, body: { appendChild: vi.fn() } } as unknown as Document;
    const url = { createObjectURL: vi.fn(() => "blob:x"), revokeObjectURL: vi.fn() };
    let later: [() => void, number] | null = null;
    saveBlob(new Blob(["hi"]), "Report – v2.pdf", { doc, url, later: (f, ms) => (later = [f, ms]) });
    expect(clicked).toEqual([{ href: "blob:x", download: "Report – v2.pdf" }]);
    expect(a.remove).toHaveBeenCalled();
    expect(url.revokeObjectURL).not.toHaveBeenCalled();
    expect(later![1]).toBe(REVOKE_AFTER);
    later![0]();
    expect(url.revokeObjectURL).toHaveBeenCalledWith("blob:x");
  });

  it("reports progress shares", () => {
    expect(progressOf(0, 0)).toBe(1);
    expect(progressOf(50, 200)).toBe(0.25);
    expect(progressOf(300, 200)).toBe(1);
  });

  it("downloads from the mock desktop", async () => {
    const panel = new MockPanel(() => {});
    const path = "/Users/me/code/winfer/dist/bundle.js";
    const ask = (op: string, extra: Record<string, unknown> = {}) => {
      const r = panel.handle({ t: "files.call", op, workspaceId: "w", path, ...extra } as never)!;
      return r.error ? Promise.reject(new Error(r.error)) : Promise.resolve(r.value as never);
    };
    const progress: number[] = [];
    const { blob, stat } = await fetchFile({ stat: () => ask("download_stat"), chunk: (offset, len) => ask("download_chunk", { offset, len }) }, { onProgress: (r) => progress.push(r) });
    expect(stat.size).toBeGreaterThan(CHUNK);
    expect(progress.length).toBeGreaterThan(2);
    expect(await blob.text()).toBe("console.log('winfer');\n".repeat(30_000));
    const listed = panel.handle({ t: "files.call", op: "list", workspaceId: "w" } as never)!.value as { entries: { name: string; modified?: number }[] };
    expect(listed.entries.find((e) => e.name === "dist")?.modified).toBeTypeOf("number");
    expect(panel.handle({ t: "files.call", op: "download_stat", workspaceId: "w", path: "/etc/passwd" } as never)!.error).toBeTruthy();
  });
});
