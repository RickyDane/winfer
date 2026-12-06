// The desktop's Files panel on the phone: the files open in its viewer and the workspace's folders;
// a file shows rendered (markdown), as numbered lines or as an image, and can be edited, commented
// on (`<!-- @user: … -->`, as on the desktop) and shown on the desktop.
import { useEffect, useMemo, useRef, useState } from "react";
import type { DesktopClient } from "../client";
import { DownloadCancelled, fetchFile, progressOf, saveBlob } from "../download";
import { go, haptic, panelBack, useClient } from "../hooks";
import { forMachine } from "../multi";
import type { DownloadChunk, DownloadStat, FileData, FileEntry, FilesOp } from "../protocol";
import { Icon, linkState } from "./common";
import { SORTS, type SortKey, baseName as base, crumbs, entryMeta, fileIcon, formatSize as size, joinPath, parentOf as parent, relativeTo, samePath, visibleEntries } from "./filesKit";
import { Markdown } from "./Markdown";
import { BarButton, Notice, PanelBar, call } from "./panelKit";
import { Sheet } from "./Pickers";
import { Segmented } from "./widgets";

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
    <button className="icon-btn" aria-label={`Download ${base(path)}`} title="Download" disabled={!!dl.active} data-busy={busy || undefined} onClick={(e) => (e.stopPropagation(), dl.start(path))}>
      <Icon name="download" size={15} />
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
  const [path, setPath] = useState<string | null>(opened ?? null);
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
    return <FileView client={client} workspaceId={workspaceId} path={path} root={docs?.root ?? listing?.root ?? ""} dl={dl} onBack={() => (opened ? go(panelBack()) : (setPath(null), void loadDocs()))} />;

  const root = listing?.root ?? docs?.root ?? "";
  const atRoot = !listing || samePath(listing.dir, listing.root);
  const back = () => listing && void list(parent(listing.dir));
  const trail = listing ? crumbs(listing.dir, listing.root, ws?.name ?? "") : [];

  return (
    <div className="screen panel-screen">
      <PanelBar title="Files" subtitle={ws?.name} back={view === "browse" && !atRoot ? back : undefined}>
        <BarButton icon="refresh" label="Refresh" onClick={() => (view === "open" ? void loadDocs() : void list(listing?.dir))} />
      </PanelBar>
      <div className="filters">
        <Segmented
          options={[
            { value: "open", label: "Open", count: docs?.docs.length },
            { value: "browse", label: "Browse" },
          ]}
          value={view}
          onChange={setView}
        />
      </div>
      {err && <p className="inline-error panel-error">{err}</p>}
      <div className="scroll">
        {view === "open" ? (
          !docs ? (
            <Notice icon="file" title="Loading…" />
          ) : docs.docs.length === 0 ? (
            <Notice icon="file" title="No files open" text="Files agents show you, and ones you open here, appear in the desktop's Files panel." action={{ label: "Browse the workspace", onClick: () => setView("browse") }} />
          ) : (
            (docs.groups ?? [{ id: "", name: "", docs: docs.docs, here: true }]).map((g, _, all) => (
              <section key={g.id} className="group files-group">
                {(all.length > 1 || !g.here) && <h2>{g.name}</h2>}
                <div className="group-card file-list">
                  {g.docs.map((d) => (
                    <div key={d} className="file-row">
                      <button className="row" onClick={() => setPath(d)}>
                        <span className="row-icon">
                          <Icon name={fileIcon(d)} size={15} />
                        </span>
                        <span className="row-main">
                          <b>{base(d)}</b>
                          <span>
                            {relative(parent(d), root)}
                            {d === docs.active ? " · shown on the desktop" : ""}
                          </span>
                        </span>
                      </button>
                      <DownloadButton dl={dl} path={d} />
                      <button className="icon-btn" aria-label="Close" title="Close on the desktop" onClick={() => void op("close", { path: d }).then(loadDocs)}>
                        <Icon name="x" size={15} />
                      </button>
                    </div>
                  ))}
                </div>
              </section>
            ))
          )
        ) : !listing ? (
          <Notice icon="folder" title="Loading…" />
        ) : (
          <>
            <div className="file-crumbs" ref={crumbBar} role="navigation" aria-label="Folder path">
              {trail.map((c, i) => (
                <span key={c.path} className="file-crumb-item">
                  {i > 0 && <Icon name="right" size={12} />}
                  <button className="file-crumb-btn" data-on={i === trail.length - 1 || undefined} disabled={i === trail.length - 1} onClick={() => void list(c.path)}>
                    {c.label}
                  </button>
                </span>
              ))}
            </div>
            <div className="file-tools">
              <label className="file-filter">
                <Icon name="search" size={14} />
                <input type="search" value={filter} onChange={(e) => setFilter(e.target.value)} placeholder="Filter this folder" autoCapitalize="off" autoCorrect="off" spellCheck={false} aria-label="Filter" />
              </label>
              <label className="file-sort" title="Sort">
                <Icon name="sort" size={14} />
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
                className="icon-btn"
                aria-pressed={hidden}
                aria-label={hidden ? "Hide hidden files" : "Show hidden files"}
                title={hidden ? "Hide hidden files" : `Show hidden files${hiddenCount ? ` (${hiddenCount})` : ""}`}
                onClick={() => {
                  setHidden(!hidden);
                  keep("winfer.files.hidden", hidden ? "0" : "1");
                }}
              >
                <Icon name={hidden ? "eye" : "eyeOff"} size={15} />
              </button>
            </div>
            <div className="group-card file-list">
              {!atRoot && (
                <button className="row" onClick={() => void list(parent(listing.dir))}>
                  <span className="row-icon">
                    <Icon name="back" size={15} />
                  </span>
                  <span className="row-main">
                    <b>..</b>
                  </span>
                </button>
              )}
              {listing.entries.length === 0 ? (
                <p className="file-crumb">Empty folder</p>
              ) : shown.length === 0 ? (
                <p className="file-crumb">{filter ? `Nothing matches “${filter}”` : `Only hidden files (${hiddenCount})`}</p>
              ) : null}
              {shown.map((e) => {
                const full = joinPath(listing.dir, e.name);
                const meta = entryMeta(e);
                return (
                  <div key={e.name} className="file-row" data-hidden={e.name.startsWith(".") || undefined}>
                    <button className="row" onClick={() => (e.dir ? void list(full) : setPath(full))}>
                      <span className="row-icon">
                        <Icon name={fileIcon(e.name, e.dir)} size={15} />
                      </span>
                      <span className="row-main">
                        <b>{e.name}</b>
                        {meta && <span>{meta}</span>}
                      </span>
                      {e.dir && <Icon name="right" size={16} />}
                    </button>
                    {!e.dir && <DownloadButton dl={dl} path={full} />}
                  </div>
                );
              })}
            </div>
          </>
        )}
      </div>
      <DownloadBar dl={dl} />
    </div>
  );
}

function FileView({ client, workspaceId, path, root, dl, onBack }: { client: DesktopClient; workspaceId: string; path: string; root: string; dl: Downloads; onBack: () => void }) {
  const [file, setFile] = useState<FileData | null>(null);
  const [err, setErr] = useState<string | null>(null);
  const [source, setSource] = useState(false);
  const [draft, setDraft] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [line, setLine] = useState<number | null>(null);
  const [comment, setComment] = useState("");
  const [note, setNote] = useState<string | null>(null);

  const op = <T,>(o: FilesOp, extra: Record<string, unknown> = {}) => call<T>(client, { t: "files.call", op: o, workspaceId, path, ...extra });
  const load = () =>
    op<FileData>("read")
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
          <Markdown text={showComments(file.text)} />
        </div>
      );
    return (
      <div className="file-code" role="list">
        {lines.map((l, i) => (
          <div key={i} className="file-line" role="listitem" data-on={line === i + 1 || undefined} onClick={() => setLine(i + 1)}>
            <span className="file-ln">{i + 1}</span>
            <span className="file-tx">{l || " "}</span>
          </div>
        ))}
      </div>
    );
  };

  const editable = file && !file.readOnly && (file.kind === "text" || file.kind === "markdown");
  return (
    <div className="screen panel-screen">
      <PanelBar title={base(path)} subtitle={relative(parent(path), root)} back={draft !== null ? () => setDraft(null) : onBack}>
        {draft !== null ? (
          <BarButton icon="save" label="Save" disabled={busy} onClick={() => void save()} />
        ) : (
          <>
            {markdown && <BarButton icon={source ? "eye" : "code"} label={source ? "Rendered" : "Source (tap a line to comment)"} onClick={() => setSource((s) => !s)} />}
            {editable && <BarButton icon="pencil" label="Edit" onClick={() => text !== null && setDraft(text)} />}
            <BarButton icon="download" label="Download" disabled={!!dl.active} onClick={() => dl.start(path)} />
            <BarButton
              icon="open"
              label="Show on the desktop"
              onClick={() =>
                void op("open")
                  .then(() => setNote("Shown in the desktop's Files panel"))
                  .catch((e: Error) => setErr(e.message))
              }
            />
          </>
        )}
      </PanelBar>
      {err && file && (
        <p className="inline-error panel-error">
          {err}{" "}
          <button className="btn sm ghost" onClick={() => { setErr(null); setDraft(null); void load(); }}>
            Reload
          </button>
        </p>
      )}
      {note && <p className="panel-toast">{note}</p>}
      <div className="scroll file-scroll">{body()}</div>
      <DownloadBar dl={dl} />
      {line !== null && draft === null && editable && (
        <Sheet title={`Comment after line ${line}`} sub={lines[line - 1]?.trim().slice(0, 80) || undefined} label="Comment" onClose={() => setLine(null)}>
          <div className="sheet-body file-comment">
            <textarea value={comment} onChange={(e) => setComment(e.target.value)} placeholder="Your comment for the agent" autoFocus />
            <button className="btn primary block" disabled={busy || !comment.trim()} onClick={() => void addComment()}>
              {busy ? "Adding…" : "Add comment"}
            </button>
          </div>
        </Sheet>
      )}
    </div>
  );
}
