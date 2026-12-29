// A PDF in the phone's file viewer, drawn with pdf.js: phone browsers show an embedded PDF's first
// page only, or none. Loaded on demand (`lazy` in Files), as pdf.js is big.
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { GlobalWorkerOptions, getDocument, version, type PDFPageProxy } from "pdfjs-dist/legacy/build/pdf.mjs";
import workerUrl from "pdfjs-dist/legacy/build/pdf.worker.min.mjs?url";
import { fetchFile, progressOf, type DownloadSource } from "../download";
import { clampZoom, pageAt, pixelRatio, turned } from "../ui/pdfMath";
import { formatSize } from "./filesKit";
import { Notice } from "./panelKit";

GlobalWorkerOptions.workerSrc = workerUrl;
/** pdf.js' fonts, character maps and image decoders (see vite.config.ts). */
const asset = (dir: string) => new URL(`pdfjs-${version}/${dir}/`, document.baseURI).href;

/** Bigger files are only fetched after a tap. */
const ASK_ABOVE = 50 * 1024 * 1024;
/** Around and between pages at zoom 1. */
const GAP = 8;

interface Sheet {
  page: PDFPageProxy;
  ratio: number;
}
interface Opened {
  sheets: Sheet[];
  close: () => void;
}

class Locked extends Error {}

async function openPdf(data: Uint8Array): Promise<Opened> {
  const task = getDocument({ data, cMapUrl: asset("cmaps"), standardFontDataUrl: asset("standard_fonts"), wasmUrl: asset("wasm"), iccUrl: asset("iccs") });
  const close = () => void task.destroy().catch(() => {});
  try {
    const doc = await task.promise;
    const pages = await Promise.all(Array.from({ length: doc.numPages }, (_, i) => doc.getPage(i + 1)));
    const sheets = pages.map((page) => {
      const { width, height } = page.getViewport({ scale: 1 });
      return { page, ratio: height / width };
    });
    return { sheets, close };
  } catch (e) {
    close();
    const name = (e as Error).name;
    if (name === "PasswordException") throw new Locked("It's protected with a password. Download it to open it in another app.");
    if (name === "InvalidPDFException") throw new Error("It isn't a valid PDF.");
    throw e;
  }
}

type State = { kind: "loading"; received: number; total: number } | { kind: "big"; size: number } | { kind: "error"; text: string; locked?: boolean } | { kind: "ready"; sheets: Sheet[] };

export function PdfView({ source, onDownload }: { source: DownloadSource; onDownload: () => void }) {
  const [state, setState] = useState<State>({ kind: "loading", received: 0, total: 0 });
  const [big, setBig] = useState(false);
  const [version, setVersion] = useState(0);
  const live = useRef<Opened | null>(null);
  const shown = useRef<string | null>(null);

  useEffect(() => {
    const ctl = new AbortController();
    // A document already on screen stays there until its new version is in.
    const waiting = (next: State) => !ctl.signal.aborted && setState((s) => (s.kind === "ready" ? s : next));
    void (async () => {
      try {
        const stat = await source.stat();
        if (stat.size > ASK_ABOVE && !big) return waiting({ kind: "big", size: stat.size });
        const { blob } = await fetchFile({ stat: async () => stat, chunk: source.chunk }, { signal: ctl.signal, onProgress: (received, total) => waiting({ kind: "loading", received, total }) });
        const opened = await openPdf(new Uint8Array(await blob.arrayBuffer()));
        if (ctl.signal.aborted) return opened.close();
        live.current?.close();
        live.current = opened;
        shown.current = `${stat.modified}:${stat.size}`;
        setState({ kind: "ready", sheets: opened.sheets });
      } catch (e) {
        waiting({ kind: "error", text: (e as Error).message, locked: e instanceof Locked });
      }
    })();
    return () => ctl.abort();
  }, [source, big, version]);
  useEffect(
    () => () => {
      live.current?.close();
      live.current = null;
    },
    [],
  );
  // Back in the app: the agent may have written it anew.
  useEffect(() => {
    const vis = () => {
      if (document.visibilityState !== "visible" || !shown.current) return;
      source.stat().then(
        (s) => `${s.modified}:${s.size}` !== shown.current && setVersion((v) => v + 1),
        () => {},
      );
    };
    document.addEventListener("visibilitychange", vis);
    return () => document.removeEventListener("visibilitychange", vis);
  }, [source]);

  if (state.kind === "ready") return <Pages sheets={state.sheets} />;
  if (state.kind === "error")
    return <Notice icon="alert" title="Can't open it" text={state.text} action={state.locked ? { label: "Download", onClick: onDownload } : { label: "Try again", onClick: () => (setState({ kind: "loading", received: 0, total: 0 }), setVersion((v) => v + 1)) }} />;
  if (state.kind === "big")
    return (
      <>
        <Notice icon="file" title="A big PDF" text={`${formatSize(state.size)} to load from your computer.`} action={{ label: "Open it", onClick: () => (setState({ kind: "loading", received: 0, total: state.size }), setBig(true)) }} />
        <button className="btn ghost" style={{ alignSelf: "center" }} onClick={onDownload}>
          Download instead
        </button>
      </>
    );
  return (
    <div className="empty" role="status">
      <h2>Loading…</h2>
      {state.total > 0 && (
        <>
          <p>{`${formatSize(state.received)} of ${formatSize(state.total)}`}</p>
          <span className="dl-track pdf-track">
            <span className="dl-fill" style={{ width: `${Math.round(progressOf(state.received, state.total) * 100)}%` }} />
          </span>
        </>
      )}
    </div>
  );
}

/** The pages under each other, as wide as the screen; pinch or double-tap zooms. */
function Pages({ sheets }: { sheets: Sheet[] }) {
  const [scroller, setScroller] = useState<HTMLDivElement | null>(null);
  const [room, setRoom] = useState(0);
  const [zoom, setZoom] = useState(1);
  /** The page width canvases are drawn for; follows once a zoom or turn settles. */
  const [drawn, setDrawn] = useState(0);
  const [at, setAt] = useState(1);
  const ratios = useMemo(() => sheets.map((s) => s.ratio), [sheets]);
  const width = Math.max(0, room - 2 * GAP) * zoom;

  useEffect(() => {
    if (!scroller) return;
    const seen = new ResizeObserver(() => setRoom(scroller.clientWidth));
    seen.observe(scroller);
    return () => seen.disconnect();
  }, [scroller]);
  useEffect(() => {
    if (!width) return;
    const t = setTimeout(() => setDrawn(width), drawn ? 180 : 0);
    return () => clearTimeout(t);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [width]);

  // What's on screen now (state may be ahead of it), and the point a zoom keeps under the fingers.
  const laid = useRef({ width: 0, height: 0, zoom: 1 });
  const hold = useRef<{ x: number; y: number; toX: number; toY: number } | null>(null);
  const zoomTo = useCallback(
    (next: number, x: number, y: number, toX = x, toY = y) => {
      if (!scroller) return;
      const z = laid.current.zoom;
      hold.current = { x: (scroller.scrollLeft + x) / z, y: (scroller.scrollTop + y) / z, toX, toY };
      setZoom(clampZoom(next));
    },
    [scroller],
  );
  useLayoutEffect(() => {
    if (!scroller || !width) return;
    const h = hold.current;
    if (h) {
      scroller.scrollLeft = h.x * zoom - h.toX;
      scroller.scrollTop = h.y * zoom - h.toY;
    } else if (laid.current.width && scroller.scrollTop > 0) {
      const middle = scroller.scrollTop + laid.current.height / 2;
      scroller.scrollTop = turned(ratios, laid.current.width, width, GAP * zoom, middle) - scroller.clientHeight / 2;
    }
    hold.current = null;
    laid.current = { width, height: scroller.clientHeight, zoom };
  }, [scroller, width, zoom, ratios]);

  useEffect(() => {
    if (!scroller) return;
    let from: { gap: number; zoom: number; x: number; y: number } | null = null;
    const read = (e: TouchEvent) => {
      const [a, b] = [e.touches[0], e.touches[1]];
      const box = scroller.getBoundingClientRect();
      return { gap: Math.hypot(a.clientX - b.clientX, a.clientY - b.clientY) || 1, x: (a.clientX + b.clientX) / 2 - box.left, y: (a.clientY + b.clientY) / 2 - box.top };
    };
    const start = (e: TouchEvent) => void (from = e.touches.length === 2 ? { ...read(e), zoom: laid.current.zoom } : null);
    const move = (e: TouchEvent) => {
      if (!from || e.touches.length !== 2) return;
      if (e.cancelable) e.preventDefault();
      const now = read(e);
      zoomTo((from.zoom * now.gap) / from.gap, from.x, from.y, now.x, now.y);
      from = { ...from, x: now.x, y: now.y };
    };
    // Safari's own page zoom.
    const stop = (e: Event) => e.preventDefault();
    scroller.addEventListener("touchstart", start, { passive: true });
    scroller.addEventListener("touchend", start, { passive: true });
    scroller.addEventListener("touchmove", move, { passive: false });
    scroller.addEventListener("gesturestart", stop);
    return () => {
      scroller.removeEventListener("touchstart", start);
      scroller.removeEventListener("touchend", start);
      scroller.removeEventListener("touchmove", move);
      scroller.removeEventListener("gesturestart", stop);
    };
  }, [scroller, zoomTo]);

  const tap = useRef({ t: 0, x: 0, y: 0 });
  return (
    <div className="pdf">
      <div
        className="pdf-scroll"
        ref={setScroller}
        onScroll={(e) => {
          const el = e.currentTarget;
          // A short last page never gets to the middle.
          const end = el.scrollTop > 0 && el.scrollTop + el.clientHeight >= el.scrollHeight - 2;
          setAt(end ? sheets.length : pageAt(ratios, width, GAP * zoom, el.scrollTop + el.clientHeight / 2));
        }}
        onClick={(e) => {
          const last = tap.current;
          const now = { t: e.timeStamp, x: e.clientX, y: e.clientY };
          const twice = now.t - last.t < 320 && Math.hypot(now.x - last.x, now.y - last.y) < 30;
          tap.current = twice ? { t: 0, x: 0, y: 0 } : now;
          const box = e.currentTarget.getBoundingClientRect();
          if (twice) zoomTo(zoom > 1.05 ? 1 : 2.5, e.clientX - box.left, e.clientY - box.top);
        }}
      >
        {width > 0 && (
          <div className="pdf-pages" style={{ "--pw": `${width}px`, "--gap": `${GAP * zoom}px` } as React.CSSProperties}>
            {sheets.map((s, i) => (
              <Page key={i} n={i + 1} sheet={s} width={drawn} root={scroller} />
            ))}
          </div>
        )}
      </div>
      <span className="pdf-at" aria-live="off">
        {Math.min(at, sheets.length)} / {sheets.length}
      </span>
    </div>
  );
}

/** One page, drawn while it's near the screen (canvases are memory-hungry). */
const Page = memo(function Page({ n, sheet, width, root }: { n: number; sheet: Sheet; width: number; root: HTMLElement | null }) {
  const spot = useRef<HTMLDivElement>(null);
  const [near, setNear] = useState(false);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    if (!spot.current || !root) return;
    const seen = new IntersectionObserver((e) => setNear(e[e.length - 1].isIntersecting), { root, rootMargin: "75% 0px" });
    seen.observe(spot.current);
    return () => seen.disconnect();
  }, [root]);
  useEffect(() => {
    const el = spot.current;
    if (!el || !width) return;
    // Emptied by hand: Safari holds on to a dropped canvas' memory for a while.
    const swap = (next?: HTMLCanvasElement) => {
      el.querySelectorAll("canvas").forEach((c) => ((c.width = 0), c.remove()));
      if (next) el.append(next);
    };
    if (!near) return swap();
    const css = sheet.page.getViewport({ scale: 1 });
    const scale = (width / css.width) * pixelRatio(width, width * sheet.ratio, devicePixelRatio || 1);
    const viewport = sheet.page.getViewport({ scale });
    const canvas = document.createElement("canvas");
    canvas.width = Math.floor(viewport.width);
    canvas.height = Math.floor(viewport.height);
    const task = sheet.page.render({ canvas, viewport });
    let gone = false;
    task.promise.then(
      () => {
        if (gone) return;
        swap(canvas);
        setFailed(false);
      },
      () => !gone && setFailed(true),
    );
    return () => {
      gone = true;
      task.cancel();
    };
  }, [near, sheet, width]);
  return (
    <div ref={spot} className="pdf-page" role="img" aria-label={`Page ${n}`} style={{ aspectRatio: `1 / ${sheet.ratio}` }}>
      {failed && <small>Page {n} couldn't be drawn.</small>}
    </div>
  );
});
