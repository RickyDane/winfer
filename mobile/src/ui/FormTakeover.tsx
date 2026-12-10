import { useState } from "react";
import { haptic } from "../hooks";
import type { Form } from "../protocol";
import { PMark } from "./icons";
import { I } from "./icons";

/**
 * A whole form of questions (feature `form`) in the composer's place: one at a time, Back and
 * Skip between them, the answers kept here until Submit sends them all (`answer`).
 */
export function FormTakeover({ form, who, provider, ready, busy, err, onSubmit }: { form: Form; who: string; provider: string | null | undefined; ready: boolean; busy: boolean; err: string | null; onSubmit: (answers: string[]) => void }) {
  const [step, setStep] = useState(0);
  const [answers, setAnswers] = useState<string[]>(() => form.questions.map(() => ""));
  const [own, setOwn] = useState<string[]>(() => form.questions.map(() => ""));
  const q = form.questions[step];
  const total = form.offset + form.questions.length;
  const at = form.offset + step + 1;
  const last = step === form.questions.length - 1;
  const value = (own[step] ?? "").trim() || answers[step];
  const put = (list: string[], v: string) => list.map((x, i) => (i === step ? v : x));
  const next = (chosen: string) => {
    const all = put(answers, chosen);
    setAnswers(all);
    if (last) onSubmit(all);
    else setStep(step + 1);
  };
  if (!q) return null;
  return (
    <div className="cwrap">
      {err && <div className="err-line">{err}</div>}
      <div className="take q">
        <div className="tk-h">
          <PMark p={provider} px={16} />
          <b>{q.header || who}</b>
          <span className="sp" />
          {total > 1 && (
            <>
              <span className="tnum">
                {at} of {total}
              </span>
              <span className="qprog">
                {Array.from({ length: total }, (_, k) => (
                  <i key={k} className={k < at - 1 ? "f" : k === at - 1 ? "c" : ""} />
                ))}
              </span>
            </>
          )}
        </div>
        <div className="tk-q sel">{q.question}</div>
        <div className="tk-opts">
          {q.options.map((o, k) => (
            <button
              key={o.label}
              className={`qo${answers[step] === o.label && !own[step] ? " sel" : ""}`}
              disabled={!ready || busy}
              onClick={() => (haptic(5), setAnswers(put(answers, o.label)), setOwn(put(own, "")))}
            >
              <span className="k">{k + 1}</span>
              <div className="tx">
                {o.label}
                {o.detail && <small>{o.detail}</small>}
              </div>
              <I n="check" s="s" className="ck" />
            </button>
          ))}
          <label className="qo own">
            <span className="k">{q.options.length + 1}</span>
            <input
              value={own[step] ?? ""}
              onChange={(e) => setOwn(put(own, e.target.value))}
              placeholder={q.multi ? "Your answer (several: comma-separated)…" : "Your own answer…"}
              enterKeyHint={last ? "send" : "next"}
              onKeyDown={(e) => e.key === "Enter" && value && next(value)}
            />
          </label>
        </div>
        <div className="tk-f">
          <button className="btn sm ghost" disabled={step === 0 || busy} onClick={() => (haptic(5), setStep(step - 1))}>
            Back
          </button>
          <span className="sp" />
          <button className="btn sm ghost" disabled={!ready || busy} onClick={() => (haptic(5), setOwn(put(own, "")), next(""))}>
            Skip
          </button>
          <button className="btn sm pri" style={{ minWidth: 84 }} disabled={!ready || busy || !value} onClick={() => (haptic([8, 30, 8]), next(value))}>
            {busy ? <span className="spin" /> : last ? "Submit" : "Next"}
          </button>
        </div>
      </div>
    </div>
  );
}
