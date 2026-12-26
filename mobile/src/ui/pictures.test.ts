import { describe, expect, it, vi } from "vitest";
import type { DesktopClient } from "../client";
import type { DesktopMsg, PhoneMsg } from "../protocol";
import { besideFile, isWebPicture, pictureLoader, userPictures } from "./pictures";

describe("pictures in a thread", () => {
  it("shows a message's pictures instead of the words that stood for them", () => {
    const msg = { id: "k1", ts: 5, text: "look\n[File: notes.txt]\n[File: shot.png]", images: [{ name: null }, { name: "shot.png" }] };
    expect(userPictures(msg)).toEqual({
      text: "look\n[File: notes.txt]",
      pictures: [
        { ref: { toolId: "k1", image: 0, ts: 5 }, name: "Picture" },
        { ref: { toolId: "k1", image: 1, ts: 5 }, name: "shot.png" },
      ],
    });
  });
  it("finds uploads by the paths in the text, and leaves other files and text alone", () => {
    const up = (text: string) => userPictures({ id: "u", ts: null, text });
    expect(up('see\n@"/up/k1/my shot.JPG"\n@"/up/k2/spec.pdf"')).toEqual({ text: 'see\n\n@"/up/k2/spec.pdf"', pictures: [{ ref: { path: "/up/k1/my shot.JPG" }, name: "my shot.JPG" }] });
    expect(up('@"C:\\up\\a.png"')).toEqual({ text: "", pictures: [{ ref: { path: "C:\\up\\a.png" }, name: "a.png" }] });
    expect(up("  plain a.png \n\n\n text")).toEqual({ text: "  plain a.png \n\n\n text", pictures: [] });
  });
  it("asks the thread's machine once per picture, and again after a failure", async () => {
    const answers: DesktopMsg[] = [
      { t: "ack", id: "1", ok: false, error: "This picture isn't on this machine." },
      { t: "media", kind: "image", mime: "image/png", data: "QUJD" },
    ];
    const request = vi.fn(async (_: PhoneMsg) => answers.shift()!);
    const load = pictureLoader({ request } as unknown as DesktopClient, "p");
    await expect(load({ path: "/a.png" })).rejects.toThrow("isn't on this machine");
    expect(await load({ path: "/a.png" })).toMatch(/^blob:/);
    expect(await load({ path: "/a.png" })).toMatch(/^blob:/);
    expect(request).toHaveBeenCalledTimes(2);
    expect(request).toHaveBeenLastCalledWith({ t: "media", paneId: "p", path: "/a.png" });
  });
  it("resolves a document's pictures next to it", () => {
    expect(besideFile("/repo/docs/guide.md", "../img/a%20b.png")).toBe("/repo/img/a b.png");
    expect(besideFile("/repo/README.md", "./logo.png?raw=1")).toBe("/repo/logo.png");
    expect(besideFile("/repo/README.md", "/abs/x.png")).toBe("/abs/x.png");
    expect(isWebPicture("https://x.dev/a.png") && !isWebPicture("docs/a.png")).toBe(true);
  });
});
