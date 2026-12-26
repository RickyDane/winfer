import type { DesktopClient } from "../client";
import { fromB64 } from "../download";
import type { Message } from "../protocol";

// The pictures in a thread's text, which live on its machine (feature `pictures`): files a message
// names, and what the user attached to one. Each is fetched once with `media` when it's scrolled to.

/** Which picture: a file the text names, or the `image`th of the user's message `toolId`. */
export type PictureRef = { path: string } | { toolId: string; image: number; ts: number | null };
/** Fetches a picture; resolves to a URL an `<img>` can show. */
export type LoadPicture = (ref: PictureRef) => Promise<string>;

/** Whether an image source needs no machine: the web, or data in the text itself. */
export const isWebPicture = (src: string) => /^(https?:|data:|blob:)/i.test(src);

const loaded = new Map<string, Promise<string>>();

export const pictureLoader =
  (client: DesktopClient, paneId: string): LoadPicture =>
  (ref) => {
    // A message's time too: ids start over when the desktop restarts.
    const key = [paneId, ...Object.values(ref)].join("\0");
    let got = loaded.get(key);
    if (!got) {
      const ask = "path" in ref ? { path: ref.path } : { toolId: ref.toolId, image: ref.image };
      got = client.request({ t: "media", paneId, ...ask }).then((r) => {
        if (r.t === "ack" && !r.ok) throw new Error(r.error || "Couldn't load it.");
        if (r.t === "error") throw new Error(r.error);
        if (r.t !== "media" || r.kind !== "image") throw new Error("Couldn't load it.");
        return URL.createObjectURL(new Blob([fromB64(r.data)], { type: r.mime }));
      });
      loaded.set(key, got);
      got.catch(() => loaded.delete(key));
    }
    return got;
  };

/** `@"path"` of a picture, as uploads are named in a message's text. */
const MENTION = /@"((?:[^"\\]|\\.)+\.(?:png|jpe?g|gif|webp))"/gi;

/** A user's message as it's shown: its pictures, and the text without what stood for them. */
export function userPictures(m: Pick<Message, "id" | "text" | "ts" | "images">): { text: string; pictures: { ref: PictureRef; name: string }[] } {
  let text = m.text;
  const pictures = (m.images ?? []).map(({ name }, image) => {
    if (name) text = text.replace(`[File: ${name}]`, "");
    return { ref: { toolId: m.id, image, ts: m.ts }, name: name ?? "Picture" } as { ref: PictureRef; name: string };
  });
  text = text.replace(MENTION, (_, quoted: string) => {
    const path = quoted.replace(/\\"/g, '"');
    pictures.push({ ref: { path }, name: path.split(/[\\/]/).pop() ?? path });
    return "";
  });
  return pictures.length ? { text: text.replace(/[ \t]+$/gm, "").replace(/\n{3,}/g, "\n\n").trim(), pictures } : { text, pictures };
}

/** A markdown file's image source as a path: next to the file, unless it's absolute. */
export function besideFile(file: string, src: string): string {
  let path = src.replace(/^file:\/\//i, "").replace(/[?#].*$/, "");
  try {
    path = decodeURIComponent(path);
  } catch {
    // A plain "%" in a name.
  }
  if (/^([\\/]|~\/|[a-z]:[\\/])/i.test(path)) return path;
  const sep = file.includes("\\") && !file.includes("/") ? "\\" : "/";
  const out = file.split(/[\\/]/).slice(0, -1);
  for (const part of path.split(/[\\/]/)) {
    if (part === "..") out.pop();
    else if (part && part !== ".") out.push(part);
  }
  return out.join(sep);
}
