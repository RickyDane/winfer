import { describe, expect, it } from "vitest";
import { MockClient } from "./mock";
import { diffLineKind } from "./ui/extras";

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

  it("colours diff lines", () => {
    expect(["@@ -1 +1 @@", "+a", "-b", " c", "+++ b/x", "diff --git a/x b/x"].map(diffLineKind)).toEqual(["hunk", "add", "del", "", "meta", "meta"]);
  });
});
