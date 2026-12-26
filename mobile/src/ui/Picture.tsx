import { createContext, useContext, useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { I } from "./icons";
import type { LoadPicture, PictureRef } from "./pictures";

/** How the pictures in the text around here are fetched; null where they can't be. */
export const Pictures = createContext<LoadPicture | null>(null);

/** A picture that opens full screen on a tap, and closes on the next. */
export function ZoomImg({ src, alt, className, onError }: { src: string; alt: string; className: string; onError?: () => void }) {
  const [big, setBig] = useState(false);
  return (
    <>
      <img
        className={className}
        src={src}
        alt={alt}
        referrerPolicy="no-referrer"
        onError={onError}
        onClick={(e) => {
          e.preventDefault();
          setBig(true);
        }}
      />
      {big &&
        createPortal(
          <div className="media-big" role="dialog" aria-label={alt || "Picture"} onClick={(e) => (e.stopPropagation(), setBig(false))}>
            <img src={src} alt={alt} />
          </div>,
          document.body,
        )}
    </>
  );
}

/**
 * A picture in the text: from the web (`src`), or from the thread's machine (`from`), fetched once
 * it's nearly in view. Spans only, as it can sit inside a paragraph.
 */
export function Picture({ src, from, alt }: { src?: string; from?: PictureRef; alt: string }) {
  const load = useContext(Pictures);
  const [url, setUrl] = useState<string | null>(src ?? null);
  const [error, setError] = useState<string | null>(null);
  const [near, setNear] = useState(false);
  const [tries, setTries] = useState(0);
  const spot = useRef<HTMLSpanElement>(null);
  const key = JSON.stringify(from);

  useEffect(() => {
    const el = spot.current;
    if (!el || near) return;
    const seen = new IntersectionObserver((e) => e.some((x) => x.isIntersecting) && setNear(true), { rootMargin: "600px" });
    seen.observe(el);
    return () => seen.disconnect();
  }, [near]);
  useEffect(() => {
    if (src) return setUrl(src);
    if (!load || !from || !near) return;
    let live = true;
    load(from).then(
      (u) => live && setUrl(u),
      (e) => live && setError(e instanceof Error ? e.message : String(e)),
    );
    return () => void (live = false);
    // `key` stands for `from`, which is a new object on each render.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [src, load, key, near, tries]);

  if (!src && !load) return <span className="sub">[image{alt ? `: ${alt}` : ""}]</span>;
  if (error)
    return (
      <span className="pic-note" role="button" onClick={() => (setError(null), setTries((n) => n + 1))}>
        <I n="image" s="s" /> {alt || "Picture"}: {error} <u>Retry</u>
      </span>
    );
  return (
    <span className="pic" ref={spot}>
      {url ? <ZoomImg className="media-img" src={url} alt={alt} onError={() => setError("couldn't be shown.")} /> : <span className="pic-wait" aria-label={`Loading ${alt || "picture"}`} />}
    </span>
  );
}
