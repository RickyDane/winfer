// The desktop's Files panel on the phone: the files open in its viewer and the workspace's folders;
// a file shows rendered (markdown), as numbered lines as an image or as a PDF, and can be edited, commented
// on (`<!-- @user: … -->`, as on the desktop) and shown on the desktop.
import { Suspense, lazy, useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { DesktopClient } from "../client";
import { DownloadCancelled, fetchFile, progressOf, saveBlob, type DownloadSource } from "../download";
import { goBack, haptic, useClient } from "../hooks";
import { forMachine } from "../multi";
import type { DownloadChunk, DownloadStat, FileData, FileEntry, FilesOp } from "../protocol";
import { Icon, linkState, type IconName } from "./common";
import { I } from "../ui/icons";
import { Row, Sec, Sheet } from "../ui/kit";
import { Composer } from "../ui/Composer";
import { SORTS, type SortKey, baseName as base, crumbs, entryMeta, fileIcon, formatSize as size, joinPath, parentOf as parent, relativeTo, samePath, visibleEntries } from "./filesKit";
import { Markdown } from "./Markdown";
import { FileLinks, fileRoute, isPdf, type OpenFiles } from "../ui/fileLinks";
import { Pictures } from "../ui/Picture";
import { besideFile, type LoadPicture } from "../ui/pictures";
import { BarButton, Notice, PanelBar, call } from "./panelKit";
// pdf.js is big: only loaded when a PDF opens.
const PdfView = lazy(() => import("./PdfView").then((m) => ({ default: m.PdfView })));

type Listing = { root: string; dir: string; entries: FileEntry[]; remote?: boolean };
/** The desktop viewer's open files: all of them, grouped by project (this workspace's first). */
type Docs = { root: string; docs: string[]; active: string | null; groups?: { id: string; name: string; docs: string[]; here: boolean }[] };

/** `path` from the workspace's folder, or as is outside it. */
export const relative = relativeTo;

/** Review comments shown as quotes in rendered markdown (they're HTML comments in the file). */
export function showComments(text: string): string {
  return text.replace(/<!--\s*@([\w-]+):\s*([\s\S]*?)\s*-->/g, (_, who: string, body: string) => `\n> 💬 **${who}:** ${body.replace(/\n/g, " ")}\n`);
}

type Download = { path: string; name: string; received: number; total: number };

/** One download at a time: its progress, cancel and error, shared by the lists and the file view. */
function useDownload(client: DesktopClient, workspaceId: string) {
  const [active, setActive] = useState<Download | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState<string | null>(null);
  const abort = useRef<AbortController | null>(null);
  useEffect(() => () => abort.current?.abort(), []);
  useEffect(() => {
    if (!done) return;
    const t = setTimeout(() => setDone(null), 2500);
    return () => clearTimeout(t);
  }, [done]);
  const start = async (path: string) => {
    abort.current?.abort();
    const ctl = new AbortController();
    abort.current = ctl;
    setError(null);
    setDone(null);
    setActive({ path, name: base(path), received: 0, total: 0 });
    const req = <T,>(op: FilesOp, extra: Record<string, unknown> = {}) => call<T>(client, { t: "files.call", op, workspaceId, path, ...extra });
    try {
      const { blob, stat } = await fetchFile(
        { stat: () => req<DownloadStat>("download_stat"), chunk: (offset, len) => req<DownloadChunk>("download_chunk", { offset, len }) },
        { signal: ctl.signal, onProgress: (received, total) => !ctl.signal.aborted && setActive({ path, name: base(path), received, total }) },
      );
      saveBlob(blob, stat.name || base(path));
      haptic(8);
      setDone(stat.name || base(path));
    } catch (e) {
      if (!(e instanceof DownloadCancelled)) setError(`Couldn't download ${base(path)}: ${(e as Error).message}`);
    } finally {
      if (abort.current === ctl) {
        abort.current = null;
        setActive(null);
      }
    }
  };
  const cancel = () => {
    abort.current?.abort();
    abort.current = null;
    setActive(null);
  };
  return { active, error, done, start: (p: string) => void start(p), cancel, clear: () => setError(null) };
}
type Downloads = ReturnType<typeof useDownload>;

function DownloadBar({ dl }: { dl: Downloads }) {
  if (dl.active) {
    const share = progressOf(dl.active.received, dl.active.total);
    return (
      <div className="dl-bar" role="status">
        <Icon name="download" size={15} />
        <span className="dl-main">
          <b>{dl.active.name}</b>
          <span>{dl.active.total ? `${size(dl.active.received)} of ${size(dl.active.total)}` : "Starting…"}</span>
          <span className="dl-track"><span className="dl-fill" style={{ width: `${Math.round(share * 100)}%` }} /></span>
        </span>
        <button className="btn sm ghost" onClick={dl.cancel}>Cancel</button>
      </div>
    );
  }
  if (dl.error)
    return (
      <div className="dl-bar dl-error" role="alert">
        <Icon name="alert" size={15} />
        <span className="dl-main"><span>{dl.error}</span></span>
        <button className="icon-btn" aria-label="Dismiss" onClick={dl.clear}><Icon name="x" size={15} /></button>
      </div>
    );
  if (dl.done) return <p className="panel-toast">Downloaded {dl.done}</p>;
  return null;
}

function DownloadButton({ dl, path }: { dl: Downloads; path: string }) {
  const busy = dl.active?.path === path;
  return (
    <button className="ib" aria-label={`Download ${base(path)}`} title="Download" disabled={!!dl.active} data-busy={busy || undefined} onClick={(e) => (e.stopPropagation(), dl.start(path))}>
      <I n="download" s="s" />
    </button>
  );
}

const pref = <T extends string>(key: string, fallback: T, ok: readonly T[]): T => {
  try {
    const v = localStorage.getItem(key) as T | null;
    return v && ok.includes(v) ? v : fallback;
  } catch {
    return fallback;
  }
};
const keep = (key: string, value: string) => {
  try {
    localStorage.setItem(key, value);
  } catch {
    /* private mode */
  }
};

export function Files({ client, workspaceId, path: opened }: { client: DesktopClient; workspaceId: string; path?: string }) {
  const state = useClient(client);
  const ws = state.workspaces.find((w) => w.id === workspaceId);
  // The workspace's own machine, when several are paired.
  const online = linkState(forMachine(state, ws?.machine)) === "online";
  const [view, setView] = useState<"open" | "browse">("open");
  const [docs, setDocs] = useState<Docs | null>(null);
  const [listing, setListing] = useState<Listing | null>(null);
  // The open file, on top of those whose links led to it.
  const [trail, setTrail] = useState<string[]>(opened ? [opened] : []);
  const path = trail.at(-1) ?? null;
  const setPath = (p: string) => setTrail([p]);
  const [err, setErr] = useState<string | null>(null);
  const [filter, setFilter] = useState("");
  const [sort, setSort] = useState<SortKey>(() => pref("winfer.files.sort", "name", ["name", "modified", "size"] as const));
  const [hidden, setHidden] = useState(() => pref("winfer.files.hidden", "0", ["0", "1"] as const) === "1");
  const dl = useDownload(client, workspaceId);
  const crumbBar = useRef<HTMLDivElement>(null);

  const op = <T,>(o: FilesOp, extra: Record<string, unknown> = {}) => call<T>(client, { t: "files.call", op: o, workspaceId, ...extra });
  const loadDocs = () =>
    op<Docs>("docs")
      .then((d) => {
        setDocs(d);
        if (!d.docs.length && !listing) setView("browse");
      })
      .catch((e: Error) => setErr(e.message));
  const list = (dir?: string) =>
    op<Listing>("list", dir ? { dir } : {})
      .then((l) => {
        setListing((was) => {
          if (!was || !samePath(was.dir, l.dir)) setFilter("");
          return l;
        });
        setErr(null);
      })
      .catch((e: Error) => setErr(e.message));

  useEffect(() => {
    if (!online) return;
    void loadDocs();
    void list(listing?.dir);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [online, workspaceId]);
  useEffect(() => {
    const bar = crumbBar.current;
    if (bar) bar.scrollLeft = bar.scrollWidth;
  }, [listing?.dir, view]);

  const shown = useMemo(() => (listing ? visibleEntries(listing.entries, { filter, hidden, sort }) : []), [listing, filter, hidden, sort]);
  const hiddenCount = useMemo(() => listing?.entries.filter((e) => e.name.startsWith(".")).length ?? 0, [listing]);

  if (path)
    return <FileView key={`${trail.length} ${path}`} client={client} workspaceId={workspaceId} path={path} root={docs?.root ?? listing?.root ?? ""} dl={dl} onOpen={(p) => setTrail((t) => [...t, p])} onBack={() => (trail.length > 1 ? setTrail((t) => t.slice(0, -1)) : opened ? goBack("/overview") : (setTrail([]), void loadDocs()))} />;

  const root = listing?.root ?? docs?.root ?? "";
  const atRoot = !listing || samePath(listing.dir, listing.root);
  const back = () => listing && void list(parent(listing.dir));
  const folders = listing ? crumbs(listing.dir, listing.root, ws?.name ?? "") : [];

  const fr = (key: string, icon: IconName, name: string, meta: ReactNode, open: () => void, extra?: ReactNode, dim?: boolean) => (
    <div key={key} className="fr" style={dim ? { opacity: 0.6 } : undefined}>
      <button className="fr-main" onClick={() => (haptic(5), open())}>
        <Icon name={icon} size={18} className="ico" />
        <div className="tx">
          <b>{name}</b>
          {meta && <small>{meta}</small>}
        </div>
      </button>
      {extra}
    </div>
  );
  return (
    <>
      <PanelBar title="Files" subtitle={[ws?.name, view === "browse" && listing && !atRoot ? relative(listing.dir, root) : null].filter(Boolean).join(" · ")} back={view === "browse" && !atRoot ? back : undefined}>
        <BarButton icon="reload" label="Refresh" onClick={() => (view === "open" ? void loadDocs() : void list(listing?.dir))} />
      </PanelBar>
      <div className="seg2" role="tablist">
        <button role="tab" aria-selected={view === "open"} className={view === "open" ? "on" : undefined} onClick={() => setView("open")}>
          Open{docs?.docs.length ? ` ${docs.docs.length}` : ""}
        </button>
        <button role="tab" aria-selected={view === "browse"} className={view === "browse" ? "on" : undefined} onClick={() => setView("browse")}>
          All files
        </button>
      </div>
      {err && <div className="err-line top">{err}</div>}
      <div className="scroll">
        {view === "open" ? (
          !docs ? (
            <Notice icon="file" title="Loading…" />
          ) : docs.docs.length === 0 ? (
            <Notice icon="file" title="No files open" text="Files agents show you, and ones you open here, appear in winfer's Files panel." action={{ label: "Browse the project", onClick: () => setView("browse") }} />
          ) : (
            (docs.groups ?? [{ id: "", name: "", docs: docs.docs, here: true }]).map((g, _, all) => (
              <div key={g.id}>
                {(all.length > 1 || !g.here) && <Sec t={g.name} />}
                {g.docs.map((d) =>
                  fr(d, fileIcon(d), base(d), [relative(parent(d), root), d === docs.active ? "shown on your computer" : null].filter(Boolean).join(" · "), () => setPath(d), (
                    <>
                      <DownloadButton dl={dl} path={d} />
                      <button className="ib" aria-label="Close" title="Close on your computer" onClick={() => void op("close", { path: d }).then(loadDocs)}>
                        <I n="x" s="s" />
                      </button>
                    </>
                  )),
                )}
              </div>
            ))
          )
        ) : !listing ? (
          <Notice icon="folder" title="Loading…" />
        ) : (
          <>
            <div className="fcrumbs" ref={crumbBar} role="navigation" aria-label="Folder path">
              {folders.map((c, i) => (
                <span key={c.path}>
                  {i > 0 && <I n="right" s="xs" />}
                  <button className={i === folders.length - 1 ? "on" : undefined} disabled={i === folders.length - 1} onClick={() => void list(c.path)}>
                    {c.label}
                  </button>
                </span>
              ))}
            </div>
            <div className="ftools">
              <label className="search">
                <I n="search" />
                <input type="search" value={filter} onChange={(e) => setFilter(e.target.value)} placeholder="Filter this folder" autoCapitalize="off" autoCorrect="off" spellCheck={false} aria-label="Filter" />
              </label>
              <label className="ib" title="Sort">
                <I n="sort" />
                <select
                  value={sort}
                  aria-label="Sort by"
                  onChange={(e) => {
                    const v = e.target.value as SortKey;
                    setSort(v);
                    keep("winfer.files.sort", v);
                  }}
                >
                  {SORTS.map((o) => (
                    <option key={o.value} value={o.value}>
                      {o.label}
                    </option>
                  ))}
                </select>
              </label>
              <button
                className={`ib${hidden ? " on" : ""}`}
                aria-pressed={hidden}
                aria-label={hidden ? "Hide hidden files" : "Show hidden files"}
                title={hidden ? "Hide hidden files" : `Show hidden files${hiddenCount ? ` (${hiddenCount})` : ""}`}
                onClick={() => {
                  setHidden(!hidden);
                  keep("winfer.files.hidden", hidden ? "0" : "1");
                }}
              >
                <I n={hidden ? "eye" : "eyeOff"} />
              </button>
            </div>
            {!atRoot && fr("..", "back", "..", null, () => void list(parent(listing.dir)))}
            {listing.entries.length === 0 ? (
              <div className="note">Empty folder</div>
            ) : shown.length === 0 ? (
              <div className="note">{filter ? `Nothing matches “${filter}”` : `Only hidden files (${hiddenCount})`}</div>
            ) : null}
            {shown.map((e) => {
              const full = joinPath(listing.dir, e.name);
              return fr(
                e.name,
                fileIcon(e.name, e.dir),
                e.name,
                entryMeta(e),
                () => (e.dir ? void list(full) : setPath(full)),
                e.dir ? <I n="right" className="chv" /> : <DownloadButton dl={dl} path={full} />,
                e.name.startsWith("."),
              );
            })}
            <div className="note" style={{ paddingTop: 12 }}>Tap a line in a file to leave a comment for the agent.</div>
          </>
        )}
      </div>
      <DownloadBar dl={dl} />
    </>
  );
}

function FileView({ client, workspaceId, path, root, dl, onOpen, onBack }: { client: DesktopClient; workspaceId: string; path: string; root: string; dl: Downloads; onOpen: (path: string) => void; onBack: () => void }) {
  const [file, setFile] = useState<FileData | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [source, setSource] = useState(false);
  const [draft, setDraft] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [line, setLine] = useState<number | null>(null);
  const [comment, setComment] = useState("");
  const [note, setNote] = useState<string | null>(null);

  const op = <T,>(o: FilesOp, extra: Record<string, unknown> = {}) => call<T>(client, { t: "files.call", op: o, workspaceId, path, ...extra });
  // The document's own pictures, from the files next to it.
  const picture = useCallback<LoadPicture>(
    async (ref) => {
      if (!("path" in ref)) throw new Error("couldn't be shown.");
      const f = await call<FileData>(client, { t: "files.call", op: "read", workspaceId, path: besideFile(path, ref.path) });
      if (f.kind !== "image") throw new Error("couldn't be shown.");
      return `data:${f.mime};base64,${f.data}`;
    },
    [client, workspaceId, path],
  );
  const pdf = isPdf(path);
  const chunks = useMemo<DownloadSource>(() => {
    const ask = <T,>(o: FilesOp, extra: Record<string, unknown> = {}) => call<T>(client, { t: "files.call", op: o, workspaceId, path, ...extra });
    return { stat: () => ask("download_stat"), chunk: (offset, len) => ask("download_chunk", { offset, len }) };
  }, [client, workspaceId, path]);
  const opener = useRef(onOpen);
  opener.current = onOpen;
  const links = useMemo<OpenFiles>(() => ({ beside: path, route: (p) => fileRoute(workspaceId, p), open: (p) => opener.current(p) }), [workspaceId, path]);
  const load = async () =>
    // A PDF comes in chunks (`PdfView`): it's too big for one answer.
    pdf ? undefined : op<FileData>("read")
      .then((f) => {
        setFile(f);
        setErr(null);
      })
      .catch((e: Error) => setErr(e.message));
  useEffect(() => {
    void load();
    const vis = () => document.visibilityState === "visible" && draft === null && void load();
    document.addEventListener("visibilitychange", vis);
    return () => document.removeEventListener("visibilitychange", vis);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [path]);

  const text = file && "text" in file ? file.text : null;
  const lines = useMemo(() => (text ?? "").split("\n"), [text]);
  const markdown = file?.kind === "markdown";

  const save = async () => {
    if (draft === null || !file) return;
    setBusy(true);
    try {
      await op("write", { text: draft, expected: file.modified });
      haptic(8);
      setDraft(null);
      setNote("Saved");
      await load();
    } catch (e) {
      setErr((e as Error).message);
    } finally {
      setBusy(false);
    }
  };
  const addComment = async () => {
    if (line === null || !comment.trim() || !file) return;
    setBusy(true);
    try {
      await op("comment", { afterLine: line, body: comment, expected: file.modified });
      haptic(8);
      setLine(null);
      setComment("");
      setNote("Comment added");
      await load();
    } catch (e) {
      setErr((e as Error).message);
    } finally {
      setBusy(false);
    }
  };
  useEffect(() => {
    if (!note) return;
    const t = setTimeout(() => setNote(null), 1800);
    return () => clearTimeout(t);
  }, [note]);

  const body = () => {
    if (!file) return err ? <Notice icon="alert" title="Can't open it" text={err} /> : <Notice icon="file" title="Loading…" />;
    if (file.kind === "image") return <div className="file-image"><img src={`data:${file.mime};base64,${file.data}`} alt={base(path)} /></div>;
    if (file.kind === "binary" || file.kind === "large")
      return (
        <Notice
          icon={fileIcon(path)}
          title={file.kind === "binary" ? "Not a text file" : "Too big to show here"}
          text={`${size(file.size)} — download it to open it on the phone.`}
          action={dl.active ? undefined : { label: "Download", onClick: () => dl.start(path) }}
        />
      );
    if (draft !== null) return <textarea className="file-editor" value={draft} onChange={(e) => setDraft(e.target.value)} autoCapitalize="off" autoCorrect="off" spellCheck={false} />;
    if (markdown && !source)
      return (
        <div className="file-md">
          <Pictures value={picture}>
            <FileLinks value={links}>
              <Markdown text={showComments(file.text)} />
            </FileLinks>
          </Pictures>
        </div>
      );
    return (
      <div className="code" role="list">
        {lines.map((l, i) => (
          <div key={i} className={line === i + 1 ? "hl" : undefined} role="listitem" onClick={() => (haptic(4), setLine(line === i + 1 ? null : i + 1))}>
            <span className="ln">{i + 1}</span>
            {l || " "}
          </div>
        ))}
      </div>
    );
  };

  const editable = file && !file.readOnly && (file.kind === "text" || file.kind === "markdown");
  const [more, setMore] = useState(false);
  const commenting = line !== null && draft === null && !!editable;
  return (
    <>
      <PanelBar title={base(path)} subtitle={relative(parent(path), root)} back={draft !== null ? () => setDraft(null) : onBack}>
        {draft !== null ? (
          <BarButton icon="save" label="Save" disabled={busy} onClick={() => void save()} />
        ) : (
          <>
            {markdown && <BarButton icon={source ? "eye" : "code"} label={source ? "Rendered" : "Source (tap a line to comment)"} onClick={() => setSource((s) => !s)} />}
            {editable && <BarButton icon="pencil" label="Edit" onClick={() => text !== null && setDraft(text)} />}
            <BarButton icon="more" label="More" onClick={() => setMore(true)} />
          </>
        )}
      </PanelBar>
      {err && (file || pdf) && (
        <div className="err-line top">
          {err}{" "}
          <button className="btn sm ghost" onClick={() => { setErr(null); setDraft(null); void load(); }}>
            Reload
          </button>
        </div>
      )}
      {note && <p className="panel-toast">{note}</p>}
      {pdf ? (
        <Suspense fallback={<Notice icon="file" title="Loading…" />}>
          <PdfView source={chunks} onDownload={() => dl.start(path)} />
        </Suspense>
      ) : (
        <div className="scroll file-scroll">{body()}</div>
      )}
      <DownloadBar dl={dl} />
      {commenting && (
        <Composer
          value={comment}
          onChange={setComment}
          onSend={() => void addComment()}
          placeholder={`Comment on line ${line}…`}
          send={busy || !comment.trim() ? "off" : "send"}
          disabled={busy}
          above={<div className="note" style={{ padding: "0 6px 6px" }}>{lines[line! - 1]?.trim().slice(0, 80) || `Line ${line}`}</div>}
        />
      )}
      {more && (
        <Sheet label="File" title={base(path)} sub={relative(parent(path), root)} onClose={() => setMore(false)}>
          <div className="rows">
            <Row i="download" l="Download" disabled={!!dl.active} chev={false} onClick={() => (setMore(false), dl.start(path))} />
            <Row
              i="open"
              l="Show on your computer"
              d="Opens it in winfer's Files panel"
              chev={false}
              onClick={() => {
                setMore(false);
                void op("open")
                  .then(() => setNote("Shown in winfer's Files panel"))
                  .catch((e: Error) => setErr(e.message));
              }}
            />
          </div>
          <div style={{ height: 8 }} />
        </Sheet>
      )}
    </>
  );
}

