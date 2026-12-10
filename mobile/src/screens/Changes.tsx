import { useEffect, useState } from "react";
import type { DesktopClient } from "../client";
import { go, haptic, useClient } from "../hooks";
import type { Changes as ChangesData } from "../protocol";
import { I } from "../ui/icons";
import { Empty, Hdr } from "../ui/kit";
import { diffLineKind, fileDelta, splitPath } from "../ui/extras";

/**
 * A thread's changed files against its base branch (feature `changes`), the mockup's Files
 * "Changed" tab; a file opens its diff.
 */
export function Changes({ client, paneId, path }: { client: DesktopClient; paneId: string; path?: string }) {
  const state = useClient(client);
  const pane = state.panes.find((p) => p.id === paneId);
  const [data, setData] = useState<ChangesData | null>(null);
  const [diff, setDiff] = useState<{ text: string; cut: boolean } | null>(null);
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => {
    setErr(null);
    const ask = path ? client.request({ t: "changes.diff", paneId, path }) : client.request({ t: "changes.get", paneId });
    ask
      .then((r) => {
        if (r.t === "changes") setData(r);
        else if (r.t === "diff") setDiff({ text: r.diff, cut: !!r.cut });
        else if (r.t === "ack" && !r.ok) setErr(r.error ?? "Couldn't read the changes");
      })
      .catch((e: Error) => setErr(e.message));
  }, [client, paneId, path]);

  const ws = pane ? (pane.home ? "Home" : pane.workspace) : "";
  const branch = data?.branch ?? pane?.branch ?? pane?.head ?? pane?.config?.branch ?? null;
  if (path) {
    const { name, dir } = splitPath(path);
    return (
      <>
        <Hdr back={`/changes/${encodeURIComponent(paneId)}`} t={name} s={dir || ws} />
        <div className="scroll">
          {err && <Empty i="alert" t="No diff" p={err} />}
          {!diff && !err && (
            <div className="load">
              <span className="spin" /> Reading the diff…
            </div>
          )}
          {diff && (
            <div className="code diffv">
              {diff.text.split("\n").map((l, i) => (
                <div key={i} className={diffLineKind(l)}>
                  {l || " "}
                </div>
              ))}
              {diff.cut && <div className="meta">… cut off here</div>}
            </div>
          )}
        </div>
      </>
    );
  }
  return (
    <>
      <Hdr back={`/pane/${encodeURIComponent(paneId)}`} t="Changes" s={[ws, branch].filter(Boolean).join(" · ")} />
      <div className="seg2" role="tablist">
        <button role="tab" aria-selected className="on">
          Changed{data ? ` ${data.files.length}` : ""}
        </button>
        <button role="tab" aria-selected={false} disabled={!pane?.workspaceId} onClick={() => pane?.workspaceId && go(`/panel/files/${encodeURIComponent(pane.workspaceId)}`)}>
          All files
        </button>
      </div>
      <div className="scroll">
        {err && <Empty i="alert" t="Couldn't read the changes" p={err} />}
        {!data && !err && (
          <div className="load">
            <span className="spin" /> Reading the changes…
          </div>
        )}
        {data && data.files.length === 0 && <Empty i="check" t="No changes" p={data.base ? `Nothing differs from ${data.base}.` : "The working tree is clean."} />}
        {data && data.files.length > 0 && (
          <>
            <div className="note" style={{ padding: "2px 18px 6px" }}>
              {data.files.length} file{data.files.length === 1 ? "" : "s"} · <span className="add">+{data.add}</span> <span className="del">−{data.del}</span>
              {data.base ? ` · against ${data.base}` : ""}
            </div>
            {data.files.map((f) => {
              const { name, dir } = splitPath(f.path);
              return (
                <div className="fr" key={f.path}>
                  <button className="fr-main" disabled={f.binary} onClick={() => (haptic(5), go(`/changes/${encodeURIComponent(paneId)}/${encodeURIComponent(f.path)}`))}>
                    <I n="file" />
                    <div className="tx">
                      <b className="ell">{name}</b>
                      <small className="ell" style={{ display: "block" }}>
                        {dir} · {fileDelta(f)}
                      </small>
                    </div>
                    <span className={`gs ${f.kind.toLowerCase()}`}>{f.kind}</span>
                  </button>
                </div>
              );
            })}
          </>
        )}
      </div>
    </>
  );
}
