import { useEffect, useState } from "react";
import type { DesktopClient } from "../client";
import { fromB64 } from "../download";
import type { MediaData, MediaMarker, Message } from "../protocol";
import { I } from "../ui/icons";

// A chat's `show_image` / `show_html` call as the desktop draws it: the picture, or the page in a
// sandboxed frame. The row only carries a marker; the content is fetched once with `media` and kept.

/** The theme variables a page gets (`--name` on the phone → the name the page sees). */
const THEME: [string, string][] = [
  ["bg", "--bg"], ["fg", "--fg"], ["muted", "--muted"], ["accent", "--accent"], ["border", "--line"], ["panel", "--panel"],
  ["card", "--raised"], ["good", "--ok"], ["warn", "--warn"], ["bad", "--bad"], ["font", "--font"], ["mono", "--mono"],
];

function theme(): { vars: [string, string][]; dark: boolean } {
  const css = getComputedStyle(document.documentElement);
  const vars = THEME.flatMap(([name, from]): [string, string][] => {
    const v = css.getPropertyValue(from).trim();
    return v ? [[name, v]] : [];
  });
  const bg = /(\d+)[ ,]+(\d+)[ ,]+(\d+)/.exec(getComputedStyle(document.body).backgroundColor);
  const dark = bg ? 0.299 * +bg[1] + 0.587 * +bg[2] + 0.114 * +bg[3] < 128 : true;
  return { vars, dark };
}

type Loaded = { kind: "image"; url: string } | { kind: "html"; html: string; height?: number | null };
const loaded = new Map<string, Promise<Loaded>>();

function fetchMedia(client: DesktopClient, paneId: string, toolId: string, kind: MediaMarker["kind"]): Promise<Loaded> {
  const key = `${paneId}\0${toolId}\0${kind === "html" ? (theme().dark ? "d" : "l") : ""}`;
  let got = loaded.get(key);
  if (!got) {
    const { vars, dark } = theme();
    got = client.request({ t: "media", paneId, toolId, vars, dark }).then((r): Loaded => {
      if (r.t === "ack" && !r.ok) throw new Error(r.error || "Couldn't load it.");
      if (r.t === "error") throw new Error(r.error);
      if (r.t !== "media") throw new Error("Couldn't load it.");
      const d: MediaData = r;
      return d.kind === "image" ? { kind: "image", url: URL.createObjectURL(new Blob([fromB64(d.data)], { type: d.mime })) } : { kind: "html", html: d.html, height: d.height };
    });
    loaded.set(key, got);
    got.catch(() => loaded.delete(key));
  }
  return got;
}

export function MediaRow({ client, paneId, msg, media }: { client: DesktopClient; paneId: string; msg: Message; media: MediaMarker }) {
  const [data, setData] = useState<Loaded | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [tries, setTries] = useState(0);
  const [big, setBig] = useState(false);
  useEffect(() => {
    let live = true;
    setError(null);
    fetchMedia(client, paneId, msg.id, media.kind).then((d) => live && setData(d), (e) => live && setError(e instanceof Error ? e.message : String(e)));
    return () => void (live = false);
  }, [client, paneId, msg.id, media.kind, tries]);

  const label = media.kind === "image" ? media.alt || "Picture" : media.title || "Page";
  if (error)
    return (
      <div className="media-card sub" role="button" onClick={() => setTries((n) => n + 1)}>
        <I n={media.kind === "image" ? "image" : "file"} /> {label}: {error} <u>Retry</u>
      </div>
    );
  if (!data) return <div className="media-card sub">Loading {label.toLowerCase()}…</div>;
  if (data.kind === "html")
    return (
      <figure className="media-fig">
        {media.kind === "html" && media.title && <figcaption className="media-title">{media.title}</figcaption>}
        <iframe className="media-page" title={label} sandbox="allow-scripts" srcDoc={data.html} style={{ height: data.height ?? 360 }} />
      </figure>
    );
  return (
    <figure className="media-fig">
      <img className="media-img" src={data.url} alt={media.kind === "image" ? media.alt || media.caption || "" : ""} onClick={() => setBig(true)} />
      {media.kind === "image" && media.caption && <figcaption className="media-cap">{media.caption}</figcaption>}
      {big && (
        <div className="media-big" onClick={() => setBig(false)}>
          <img src={data.url} alt="" />
        </div>
      )}
    </figure>
  );
}
