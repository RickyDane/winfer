// A desktop terminal on the phone: the workspace's side terminal (or a terminal pane) streamed
// over `term.*`, typed into with the phone's keyboard and a row of keys phones lack.
import { FitAddon } from "@xterm/addon-fit";
import { Terminal } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import { useEffect, useRef, useState } from "react";
import type { DesktopClient } from "../client";
import { haptic, useClient } from "../hooks";
import { forMachine } from "../multi";
import type { DesktopMsg, PanelInfo, StreamMsg } from "../protocol";
import { I } from "../ui/icons";
import { Seg, Sheet } from "../ui/kit";
import { linkState } from "./common";
import { BarButton, PanelBar, call, fromB64, textToB64, usePoll, withCtrl } from "./panelKit";

const FONT_KEY = "winfer.termFont";

/** Keys a phone keyboard lacks, as the bytes a terminal sends for them. */
const KEYS: { label: string; title: string; data?: string; ctrl?: true }[] = [
  { label: "esc", title: "Escape", data: "\x1b" },
  { label: "tab", title: "Tab", data: "\t" },
  { label: "ctrl", title: "Control (next key)", ctrl: true },
  { label: "^C", title: "Interrupt", data: "\x03" },
  { label: "↑", title: "Up", data: "\x1b[A" },
  { label: "↓", title: "Down", data: "\x1b[B" },
  { label: "←", title: "Left", data: "\x1b[D" },
  { label: "→", title: "Right", data: "\x1b[C" },
  { label: "|", title: "Pipe", data: "|" },
  { label: "~", title: "Tilde", data: "~" },
  { label: "/", title: "Slash", data: "/" },
  { label: "-", title: "Dash", data: "-" },
];

function cssVar(name: string, fallback: string) {
  return getComputedStyle(document.documentElement).getPropertyValue(name).trim() || fallback;
}

export function Term({ client, workspaceId, paneId }: { client: DesktopClient; workspaceId: string; paneId: string }) {
  const state = useClient(client);
  const ws = state.workspaces.find((w) => w.id === workspaceId);
  // The workspace's own machine, when several are paired.
  const online = linkState(forMachine(state, ws?.machine)) === "online";
  const pane = state.panes.find((p) => p.id === paneId);
  const host = useRef<HTMLDivElement>(null);
  const term = useRef<Terminal | null>(null);
  const fit = useRef<FitAddon | null>(null);
  const ctrl = useRef(false);
  const [ctrlOn, setCtrlOn] = useState(false);
  const [exited, setExited] = useState<string | null>(null);
  const [font, setFont] = useState(() => Number(localStorage.getItem(FONT_KEY)) || 12);
  const size = useRef({ cols: 0, rows: 0 });

  const send = (data: string) => client.fire({ t: "term.in", paneId, data: textToB64(data) });

  useEffect(() => {
    const t = new Terminal({
      fontSize: font,
      fontFamily: cssVar("--mono", "ui-monospace, Menlo, monospace"),
      cursorBlink: true,
      scrollback: 5000,
      allowProposedApi: true,
      convertEol: false,
      theme: { background: "#0b0b0d", foreground: "#d6d6dc", cursor: cssVar("--accent", "#7c8cff"), selectionBackground: "rgba(124,140,255,0.35)" },
    });
    const f = new FitAddon();
    t.loadAddon(f);
    t.open(host.current!);
    term.current = t;
    fit.current = f;
    t.onData((data) => {
      if (ctrl.current) {
        ctrl.current = false;
        setCtrlOn(false);
        data = withCtrl(data);
      }
      send(data);
    });
    const off = client.onMessage((msg: DesktopMsg) => {
      const m = msg as StreamMsg;
      if (!("paneId" in m) || m.paneId !== paneId) return;
      if (m.t === "term.snapshot") {
        t.reset();
        t.write(fromB64(m.data));
        setExited(null);
      } else if (m.t === "term.out") t.write(fromB64(m.data));
      else if (m.t === "term.exit") setExited(m.gone ? "This terminal is gone on the desktop." : `The process exited (${m.code}).`);
    });
    return () => {
      off();
      t.dispose();
      term.current = null;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [client, paneId]);

  useEffect(() => {
    const t = term.current;
    if (!t) return;
    t.options.fontSize = font;
    localStorage.setItem(FONT_KEY, String(font));
    fit.current?.fit();
  }, [font]);

  // Attach (and again after reconnecting or coming back); the phone sizes the terminal while it shows it.
  useEffect(() => {
    if (!online) return;
    const attach = () => {
      if (document.visibilityState !== "visible" || !term.current) return;
      fit.current?.fit();
      const { cols, rows } = term.current;
      size.current = { cols, rows };
      client.fire({ t: "term.attach", paneId, cols, rows });
    };
    attach();
    const ro = new ResizeObserver(() => {
      const t = term.current;
      if (!t) return;
      fit.current?.fit();
      if (t.cols !== size.current.cols || t.rows !== size.current.rows) {
        size.current = { cols: t.cols, rows: t.rows };
        client.fire({ t: "term.resize", paneId, cols: t.cols, rows: t.rows });
      }
    });
    ro.observe(host.current!);
    document.addEventListener("visibilitychange", attach);
    return () => {
      ro.disconnect();
      document.removeEventListener("visibilitychange", attach);
      client.fire({ t: "term.detach", paneId });
    };
  }, [client, paneId, online]);

  const side = paneId.startsWith("side-terminal-");
  const [cmd, setCmd] = useState("");
  const [sizing, setSizing] = useState(false);
  // The workspace's terminals as tabs (the side terminal first).
  const [terms, setTerms] = useState<PanelInfo["terminals"]>([]);
  usePoll(
    () => {
      if (!online) return;
      call<PanelInfo>(client, { t: "panel.get", workspaceId })
        .then((i) => setTerms(i.terminals.filter((t) => t.side || t.running || t.id === paneId)))
        .catch(() => {});
    },
    5000,
    [workspaceId, online],
  );
  const tabs = [...terms].sort((a, b) => Number(!!b.side) - Number(!!a.side));
  const label = (t: PanelInfo["terminals"][number]) => (t.side ? "shell" : t.title);
  const runCmd = () => {
    haptic(6);
    send(`${cmd}\r`);
    setCmd("");
  };
  return (
    <>
      <PanelBar title={side ? "Terminal" : (pane?.title ?? "Terminal")} subtitle={[ws?.name, ws?.machineName].filter(Boolean).join(" · ")}>
        <BarButton icon="sliders" label="Text size" active={sizing} onClick={() => setSizing(true)} />
      </PanelBar>
      {tabs.length > 1 && (
        <div className="ttabs" role="tablist">
          {tabs.map((t) => (
            <button
              key={t.id}
              role="tab"
              aria-selected={t.id === paneId}
              className={t.id === paneId ? "on" : undefined}
              onClick={() => t.id !== paneId && location.replace(`#/panel/terminal/${encodeURIComponent(workspaceId)}/${encodeURIComponent(t.id)}`)}
            >
              {t.running && <span className="dot ok" />}
              <span className="ell">{label(t)}</span>
            </button>
          ))}
        </div>
      )}
      {exited && <div className="err-line top">{exited}</div>}
      {!online && <div className="err-line top">Your computer is offline.</div>}
      <div className="trm-wrap">
        <div className="term-host" ref={host} onClick={() => term.current?.focus()} />
      </div>
      <div className="keys" role="toolbar" aria-label="Keys">
        {KEYS.map((k) => (
          <button
            key={k.title}
            title={k.title}
            aria-label={k.title}
            aria-pressed={k.ctrl ? ctrlOn : undefined}
            className={k.ctrl && ctrlOn ? "on" : undefined}
            onPointerDown={(e) => e.preventDefault()}
            onClick={() => {
              haptic(4);
              if (k.ctrl) {
                ctrl.current = !ctrl.current;
                setCtrlOn(ctrl.current);
              } else if (k.data) send(k.data);
            }}
          >
            {k.label}
          </button>
        ))}
      </div>
      <form
        className="tline"
        onSubmit={(e) => {
          e.preventDefault();
          runCmd();
        }}
      >
        ❯
        <input value={cmd} onChange={(e) => setCmd(e.target.value)} placeholder="Type a command…" aria-label="Command" autoCapitalize="off" autoCorrect="off" spellCheck={false} enterKeyHint="send" />
        <button type="submit" className={`send${cmd ? "" : " off"}`} aria-label="Run" disabled={!online}>
          <I n="up" />
        </button>
      </form>
      {sizing && (
        <Sheet label="Text size" title="Text size" onClose={() => setSizing(false)}>
          <div style={{ padding: "4px 18px 14px" }}>
            <Seg value={String(font)} options={[10, 11, 12, 13, 14, 16].map((n) => ({ v: String(n), l: String(n) }))} onChange={(v) => setFont(Number(v))} />
          </div>
        </Sheet>
      )}
    </>
  );
}
