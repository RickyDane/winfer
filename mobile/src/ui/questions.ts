import { isFreeText, type PaneRequest, type PhoneMsg, type RequestOption } from "../protocol";
import { parseQuestion } from "./threadList";

/** A question as the composer takeover shows it: one at a time, "2 of 3", its choices and a free-text row. */
export interface QuestionView {
  name: string | null;
  step: number | null;
  total: number | null;
  body: string;
  options: RequestOption[];
  /** The "Type something" row's number, when the agent offers one. */
  free: number | null;
}

export function questionView(req: PaneRequest): QuestionView {
  const q = parseQuestion(req.text);
  const all = req.options ?? [];
  return { ...q, options: all.filter((o) => !isFreeText(o)), free: all.find(isFreeText)?.n ?? null };
}

/**
 * The message that answers: a picked choice, or your own words through the agent's "Type something"
 * row (or, when it has none, as a plain reply). Null when there's nothing to send.
 */
export function answerMsg(paneId: string, v: QuestionView, picked: number | null, own: string): PhoneMsg | null {
  const text = own.trim();
  if (text) return v.free !== null ? { t: "choose", paneId, option: v.free, text } : { t: "send", paneId, text };
  if (picked !== null) return { t: "choose", paneId, option: picked };
  return null;
}

/** Answers given on this phone, per pane, so the thread can say "Answered 3 questions · …" once the form is done. */
export interface Answer {
  label: string;
  /** How many transcript messages there were when it was answered: the summary goes after them. */
  at: number;
}
const answers = new Map<string, Answer[]>();

export function recordAnswer(paneId: string, label: string, at: number) {
  const list = answers.get(paneId) ?? [];
  // One form's answers stay together; a later form starts a new run.
  answers.set(paneId, list.length && at - list[list.length - 1].at > 2 ? [{ label, at }] : [...list, { label, at }]);
}

export const answersFor = (paneId: string): Answer[] => answers.get(paneId) ?? [];

export function answeredLine(list: Answer[]): { title: string; detail: string } | null {
  if (!list.length) return null;
  return { title: `Answered ${list.length} question${list.length === 1 ? "" : "s"}`, detail: list.map((a) => a.label).join(" · ") };
}
