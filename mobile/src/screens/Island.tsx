import { useEffect, useRef, useState } from "react";
import type { DesktopClient } from "../client";
import { go, haptic, useClient } from "../hooks";
import type { Pane } from "../protocol";
import { STATUS_LABEL } from "./common";
import { I, PMark } from "../ui/icons";
import { paneMark } from "../ui/mark";
import { pref } from "../ui/prefs";

const LOUD = new Set(["needs-input", "done", "error"]);

/** Toast at the top when another agent finishes or needs you while the app is open. */
export function Island({ client, openPaneId }: { client: DesktopClient; openPaneId: string | null }) {
  const state = useClient(client);
  const prev = useRef<Map<string, string> | null>(null);
  const [shown, setShown] = useState<Pane | null>(null);
  const [leaving, setLeaving] = useState(false);
  const drag = useRef<{ y: number; dy: number } | null>(null);
  const swiped = useRef(false);

  useEffect(() => {
    const now = new Map(state.panes.map((p) => [p.id, p.status]));
    const before = prev.current;
    prev.current = now;
    // Nothing to compare against until the first pane list arrives.
    if (!before || before.size === 0) return;
    const hit = state.panes.find((p) => LOUD.has(p.status) && before.get(p.id) !== p.status && p.id !== openPaneId && before.has(p.id));
    if (!hit || !pref("banner")) return;
    haptic(hit.status === "needs-input" ? [12, 60, 12] : 10);
    setLeaving(false);
    swiped.current = false;
    setShown(hit);
  }, [state.panes, openPaneId]);

  useEffect(() => {
    if (!shown) return;
    const t1 = setTimeout(() => setLeaving(true), 4200);
    const t2 = setTimeout(() => setShown(null), 4600);
    return () => {
      clearTimeout(t1);
      clearTimeout(t2);
    };
  }, [shown]);

  if (!shown) return null;
  const text = shown.request?.text.split("\n")[0] ?? shown.message ?? STATUS_LABEL[shown.status];
  const dismiss = () => {
    setLeaving(true);
    setTimeout(() => setShown(null), 300);
  };
  return (
    <div
      className={`banner${leaving ? " leaving" : ""}`}
      role="button"
      tabIndex={0}
      data-status={shown.status}
      key={`${shown.id}:${shown.updatedAt}`}
      onPointerDown={(e) => (drag.current = { y: e.clientY, dy: 0 })}
      onPointerMove={(e) => {
        const d = drag.current;
        if (!d) return;
        d.dy = Math.min(0, e.clientY - d.y);
        e.currentTarget.style.transform = `translateY(${d.dy}px)`;
      }}
      onPointerUp={(e) => {
        const d = drag.current;
        drag.current = null;
        e.currentTarget.style.transform = "";
        if (d && d.dy < -24) {
          swiped.current = true;
          dismiss();
        }
      }}
      onClick={() => {
        if (leaving || swiped.current) return;
        setShown(null);
        go(`/pane/${encodeURIComponent(shown.id)}`);
      }}
    >
      {shown.status === "error" ? <I n="alert" s="lg" className="badc" /> : <PMark p={paneMark(shown)} px={22} />}
      <div className="tx">
        <b>{shown.status === "needs-input" ? `${shown.title} needs you` : shown.status === "error" ? `${shown.title} stopped` : `${shown.title} is ready`}</b>
        <small>{text}</small>
      </div>
      <button className="btn sm soft">{shown.status === "needs-input" ? "Open" : "View"}</button>
    </div>
  );
}
