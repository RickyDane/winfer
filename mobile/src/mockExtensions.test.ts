import { describe, expect, it } from "vitest";
import { MockClient } from "./mock";
import type { PhoneMsg, TranscriptData, TranscriptList } from "./protocol";
import { diffLineKind } from "./ui/extras";
import { clock, joinPage } from "./ui/transcripts";

describe("demo machine's protocol extensions", () => {
  it("answers a whole form, lists changes and keeps push kinds and auto-switch", async () => {
    const mock = new MockClient();
    const bad = await mock.request({ t: "answer", paneId: "p-q", formId: "f-schema", answers: ["Reversible"] });
    expect(bad).toMatchObject({ t: "ack", ok: false });
    const ok = await mock.request({ t: "answer", paneId: "p-q", formId: "f-schema", answers: ["Reversible", "", "Timestamp"] });
    expect(ok).toMatchObject({ t: "ack", ok: true });
    const changes = await mock.request({ t: "changes.get", paneId: "p-ui" });
    expect(changes.t === "changes" && changes.files.length).toBe(4);
    expect(await mock.request({ t: "push.prefs", prefs: { ready: false } })).toMatchObject({ ok: true, value: { needs: true, ready: false, error: true } });
    await mock.request({ t: "usage.set", autoSwitch: false });
    expect(await mock.request({ t: "usage.get" })).toMatchObject({ autoSwitch: false });
    mock.close();
  });

  it("records, lists, sums up and starts a thread from a transcript", async () => {
    const mock = new MockClient();
    const call = async (msg: object) => {
      const r = await mock.request({ t: "transcripts.call", ...msg } as PhoneMsg);
      if (r.t !== "ack") throw new Error("no ack");
      return r;
    };
    const { items } = (await call({ op: "list", query: "pricing installer" })).value as TranscriptList;
    expect(items.map((t) => t.tid)).toEqual(["t2", "t1"]);
    expect((await call({ op: "get", tid: "t2", from: 0 })).value).toMatchObject({ next: null, actions: ["Ana: fix the installer's signature check", "Ask three customers about pricing"] });
    const key = "abcdefghijklmnop";
    expect((await call({ op: "add", key, started: 5, from: 0, segments: [{ at: 0, text: "hi" }] })).value).toMatchObject({ have: 1 });
    expect((await call({ op: "add", key, started: 5, from: 0, segments: [{ at: 0, text: "hi" }], ended: 9 })).value).toMatchObject({ have: 1 });
    expect((await call({ op: "thread", tid: "t2", workspaceId: mock.getState().workspaces[0]?.id ?? "ws-1", text: "Fix it" })).t).toBe("ack");
    mock.close();
  });

  it("joins a growing transcript's pages and tells times", () => {
    const page = (from: number, ...text: string[]) => ({ from, paragraphs: text.map((t) => ({ at: 0, text: t })) }) as TranscriptData;
    const first = joinPage(null, page(0, "a", "b"));
    expect(joinPage(first, page(1, "b c", "d")).paragraphs.map((p) => p.text)).toEqual(["a", "b c", "d"]);
    expect([7_000, 750_000, 3_723_000].map(clock)).toEqual(["0:07", "12:30", "1:02:03"]);
  });

  it("colours diff lines", () => {
    expect(["@@ -1 +1 @@", "+a", "-b", " c", "+++ b/x", "diff --git a/x b/x"].map(diffLineKind)).toEqual(["hunk", "add", "del", "", "meta", "meta"]);
  });
});
