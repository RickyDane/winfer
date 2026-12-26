import { describe, expect, it, vi } from "vitest";
import { BaseClient } from "./client";
import type { DesktopMsg, Message, PhoneMsg } from "./protocol";
import { CHUNK, MAX_FILE, shownText, tooBig, uploadError, uploadFiles } from "./upload";

type Upload = Extract<PhoneMsg, { t: "upload" }>;
const decode = (b64: string) => Uint8Array.from(atob(b64), (c) => c.charCodeAt(0));

describe("uploading attached files", () => {
  it("sends each file in chunks that fit a relay frame, in order", async () => {
    const bytes = Uint8Array.from({ length: CHUNK * 2 + 1000 }, (_, i) => i % 251);
    const files = [new File([bytes], "Spec v2 – Ünïcode.zip"), new File(["hi"], "notes.txt")];
    const got: Upload[] = [];
    const request = vi.fn(async (msg: PhoneMsg): Promise<DesktopMsg> => {
      got.push(msg as Upload);
      return { t: "ack", id: "x", ok: true };
    });
    const progress: [number, number][] = [];
    const uploaded = await uploadFiles(request, { paneId: "p1" }, files, (sent, total) => progress.push([sent, total]));

    expect(got.map((m) => [m.name, m.offset, m.last])).toEqual([
      ["Spec v2 – Ünïcode.zip", 0, false],
      ["Spec v2 – Ünïcode.zip", CHUNK, false],
      ["Spec v2 – Ünïcode.zip", CHUNK * 2, true],
      ["notes.txt", 0, true],
    ]);
    expect(got.every((m) => m.t === "upload" && "paneId" in m && m.paneId === "p1")).toBe(true);
    // One key per file, the same for all its chunks.
    expect(new Set(got.slice(0, 3).map((m) => m.key)).size).toBe(1);
    expect(got[3].key).not.toBe(got[0].key);
    expect(got[0].key).toMatch(/^[0-9a-f]{32}$/);
    const joined = new Uint8Array(got.slice(0, 3).flatMap((m) => Array.from(decode(m.data))));
    expect(joined).toEqual(bytes);
    // Sealed and base64url'd again, a chunk stays under the relay's 1 MiB frames.
    expect(Math.ceil(((JSON.stringify(got[0]).length + 28) * 4) / 3)).toBeLessThan(1024 * 1024);
    const total = bytes.length + 2;
    expect(progress).toEqual([[0, total], [CHUNK, total], [CHUNK * 2, total], [bytes.length, total], [total, total]]);
    expect(uploaded).toEqual([{ key: got[0].key, name: "Spec v2 – Ünïcode.zip" }, { key: got[3].key, name: "notes.txt" }]);
  });

  it("sends an empty file as one last chunk", async () => {
    const request = vi.fn(async (): Promise<DesktopMsg> => ({ t: "ack", id: "x", ok: true }));
    await uploadFiles(request, { workspaceId: "w1" }, [new File([], "empty.txt")]);
    expect(request).toHaveBeenCalledTimes(1);
    expect(request.mock.calls[0]).toMatchObject([{ workspaceId: "w1", offset: 0, size: 0, data: "", last: true }]);
  });

  it("refuses files over the limit before sending anything", async () => {
    const big = { name: "big.iso", size: MAX_FILE + 1 } as File;
    expect(tooBig(big)).toBe("big.iso is too big to send (101 MB; the limit is 100 MB).");
    expect(tooBig(new File(["x"], "ok.txt"))).toBeNull();
    const request = vi.fn();
    await expect(uploadFiles(request, { paneId: "p1" }, [new File(["x"], "ok.txt"), big])).rejects.toThrow("big.iso is too big to send");
    expect(request).not.toHaveBeenCalled();
  });

  it("tells a machine from before uploads apart from other failures", async () => {
    const old = vi.fn(async () => Promise.reject(new Error("unknown request upload")));
    await expect(uploadFiles(old, { paneId: "p1" }, [new File(["x"], "a.txt")], undefined, "Mac Studio")).rejects.toThrow(
      "Mac Studio needs a newer winfer to receive files. Update it, then send again.",
    );
    expect(uploadError(new Error("Desktop didn't answer")).message).toBe("Desktop didn't answer");
  });
});

class Client extends BaseClient {
  name = "test";
  request = vi.fn<(_: PhoneMsg) => Promise<DesktopMsg>>(async () => ({ t: "ack", id: "1", ok: true }));
  fire() {}
  reconnect() {}
  close() {}
  receive(messages: Message[]) {
    this.apply({ t: "thread", paneId: "p", source: "winfer", messages });
  }
}

describe("a message with files", () => {
  it("names the uploads and shows until its echo, which carries their paths", async () => {
    const client = new Client();
    client.receive([]);
    const files = [{ key: "k1", name: "Spec 1.zip" }];
    await client.sendMessage("p", "read this", files);
    expect(client.request).toHaveBeenCalledWith({ t: "send", paneId: "p", text: "read this", files });
    expect(client.getState().threads.p.messages.map((m) => m.text)).toEqual([shownText("read this", files)]);
    expect(shownText("read this", files)).toBe("read this\n[File: Spec 1.zip]");
    // Other messages aren't taken for its echo; its own replaces it.
    client.receive([{ id: "a", role: "user", text: "read this too", ts: null }]);
    expect(client.getState().threads.p.messages).toHaveLength(2);
    client.receive([
      { id: "a", role: "user", text: "read this too", ts: null },
      { id: "b", role: "user", text: 'read this\n@"/tmp/winfer-code/uploads/k1/Spec 1.zip"', ts: null },
    ]);
    expect(client.getState().threads.p.messages.map((m) => m.id)).toEqual(["a", "b"]);
  });
});
