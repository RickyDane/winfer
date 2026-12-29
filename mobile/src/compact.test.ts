import { describe, expect, it } from "vitest";
import vectors from "../../docs/mobile/test-vectors.json";
import { b64uDecode } from "./b64";
import { pack, readsCompact, unpack } from "./compact";

const b64 = (s: string) => btoa(s);

describe("compact form", () => {
  it("reads what the desktop's tests read", async () => {
    expect(readsCompact).toBe(true);
    for (const v of vectors.compact) expect(await unpack(b64uDecode(v.packed)), v.about).toEqual(v.msg);
  });

  it("gives messages back the same", async () => {
    const long = "the same words again and again, ".repeat(100);
    for (const msg of [
      { t: "panes.get" },
      { t: "send", paneId: "p", text: `${long}é👋` },
      { t: "term.in", paneId: "p", data: b64("a") },
      { t: "upload", data: b64(long), last: true },
      { t: "x", data: b64(long) },
      // Not base64, or not spelled as we would: stays text.
      { t: "x", data: "héllo" },
      { t: "x", data: "YQ" },
      { t: "x", data: "YR==" },
      { t: "x", data: "" },
      { t: "x", data: 5 },
    ])
      expect(await unpack(await pack(msg))).toEqual(msg);
  });

  it("shrinks text, and takes no time for uploads", async () => {
    const text = "warning: unused variable\n".repeat(200);
    expect((await pack({ t: "send", text })).length).toBeLessThan(text.length / 10);
    expect((await pack({ t: "upload", data: b64(text) }))[0] & 1).toBe(0);
  });

  it("refuses nonsense", async () => {
    for (const bad of [[], [0], [2, 0, 0, 0, 9, 123], [1, 0, 0, 0, 1, 9, 9], [6, 0, 0, 0, 2, 123, 125]]) await expect(unpack(new Uint8Array(bad)), String(bad)).rejects.toThrow();
  });
});
