import { useEffect, useRef, useState, type ReactNode, type RefObject } from "react";
import { haptic } from "../hooks";
import { I } from "./icons";

type Recognition = { start(): void; stop(): void; onresult: ((e: { results: ArrayLike<ArrayLike<{ transcript: string }>> }) => void) | null; onend: (() => void) | null; continuous: boolean; interimResults: boolean; lang: string };
const SpeechRec = (globalThis as unknown as { SpeechRecognition?: new () => Recognition; webkitSpeechRecognition?: new () => Recognition }).SpeechRecognition ??
  (globalThis as unknown as { webkitSpeechRecognition?: new () => Recognition }).webkitSpeechRecognition;

/**
 * The composer (`.cwrap > .composer`): text, then a row of chips (attach, mode, model · effort),
 * dictation and the round send button, which turns into Stop while the agent works.
 */
export function Composer({
  value, onChange, onSend, onStop, placeholder, send, disabled, tools, top, att, above, nav, inputRef, err,
}: {
  value: string;
  onChange: (v: string) => void;
  onSend: () => void;
  onStop?: () => void;
  placeholder: string;
  /** "stop" shows the Stop button (nothing typed while it works). */
  send: "send" | "stop" | "off";
  disabled?: boolean;
  tools?: ReactNode;
  top?: ReactNode;
  att?: ReactNode;
  above?: ReactNode;
  nav?: boolean;
  inputRef?: RefObject<HTMLTextAreaElement | null>;
  err?: string | null;
}) {
  const own = useRef<HTMLTextAreaElement>(null);
  const ref = inputRef ?? own;
  const [listening, setListening] = useState(false);
  const rec = useRef<Recognition | null>(null);
  useEffect(() => () => rec.current?.stop(), []);
  // Grow with the text, up to a few lines; shrink back once sent.
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    el.style.height = "auto";
    el.style.height = `${Math.min(el.scrollHeight, 168)}px`;
  }, [value, ref]);

  const dictate = () => {
    if (!SpeechRec) return;
    if (listening) return rec.current?.stop();
    const r = new SpeechRec();
    r.continuous = false;
    r.interimResults = false;
    r.lang = navigator.language;
    const before = value;
    r.onresult = (e) => {
      const said = Array.from(e.results).map((x) => x[0].transcript).join(" ");
      onChange(before ? `${before.replace(/\s+$/, "")} ${said}` : said);
    };
    r.onend = () => setListening(false);
    rec.current = r;
    haptic(6);
    setListening(true);
    r.start();
  };

  return (
    <div className={`cwrap${nav ? " nav-above" : ""}`}>
      {above}
      {err && <div className="err-line" role="alert">{err}</div>}
      <div className="composer">
        {top}
        {att}
        <textarea
          ref={ref}
          className="in"
          rows={1}
          value={value}
          enterKeyHint="enter"
          placeholder={placeholder}
          onChange={(e) => onChange(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) onSend();
          }}
        />
        <div className="tools">
          {tools}
          <span className="sp" />
          {SpeechRec && (
            <button className="chip ic" aria-label={listening ? "Stop dictation" : "Dictate"} aria-pressed={listening} onClick={dictate} style={{ color: listening ? "var(--accent)" : "var(--muted)" }}>
              <I n="mic" s="s" />
            </button>
          )}
          {send === "stop" ? (
            <button className="send stop" aria-label="Stop" disabled={disabled} onClick={() => (haptic([6, 30, 6]), onStop?.())}>
              <I n="stop" s="s" />
            </button>
          ) : (
            <button className={`send${send === "off" ? " off" : ""}`} aria-label="Send" disabled={disabled || send === "off"} onClick={() => (haptic(8), onSend())}>
              <I n="up" />
            </button>
          )}
        </div>
      </div>
    </div>
  );
}

/** A composer chip (`.chip`); `ic` for icon-only ones. */
export const Chip = ({ children, onClick, ic, label, disabled, cls }: { children: ReactNode; onClick?: () => void; ic?: boolean; label?: string; disabled?: boolean; cls?: string }) => (
  <button className={`chip${ic ? " ic" : ""}${cls ? ` ${cls}` : ""}`} aria-label={label} disabled={disabled} onClick={() => (haptic(5), onClick?.())}>
    {children}
  </button>
);
