import { describe, expect, it } from "vitest";
import { nextToSend, outboxReducer, type Outgoing } from "./outbox";
import { answeredLine, answerMsg, answersFor, questionView, recordAnswer } from "./questions";

const req = {
  kind: "question" as const,
  text: "Retention (2/3)\nHow long should old migration files stay?",
  options: [
    { n: 1, label: "Keep all", detail: "Full history" },
    { n: 2, label: "Squash yearly" },
    { n: 3, label: "Type something." },
  ],
};

describe("question flow", () => {
  it("shows one question with its step and choices, the free row apart", () => {
    const v = questionView(req);
    expect(v).toMatchObject({ name: "Retention", step: 2, total: 3, body: "How long should old migration files stay?", free: 3 });
    expect(v.options.map((o) => o.n)).toEqual([1, 2]);
  });
  it("answers with the pick, or your own words through the free row", () => {
    const v = questionView(req);
    expect(answerMsg("p", v, 2, "")).toEqual({ t: "choose", paneId: "p", option: 2 });
    expect(answerMsg("p", v, 2, " keep 5 ")).toEqual({ t: "choose", paneId: "p", option: 3, text: "keep 5" });
    expect(answerMsg("p", v, null, "")).toBeNull();
    const plain = questionView({ kind: "question", text: "Ship it?" });
    expect(answerMsg("p", plain, null, "yes")).toEqual({ t: "send", paneId: "p", text: "yes" });
  });
  it("sums up a form's answers, a later form starting over", () => {
    recordAnswer("x", "Reversible", 4);
    recordAnswer("x", "Squash yearly", 4);
    recordAnswer("x", "Only on main", 5);
    expect(answeredLine(answersFor("x"))).toEqual({ title: "Answered 3 questions", detail: "Reversible · Squash yearly · Only on main" });
    recordAnswer("x", "Later", 20);
    expect(answersFor("x").map((a) => a.label)).toEqual(["Later"]);
    expect(answeredLine([])).toBeNull();
  });
});

describe("outbox", () => {
  const o = (id: string, paneId = "p", state: Outgoing["state"] = "queued"): Outgoing => ({ id, paneId, text: id, state, at: 0 });
  it("sends queued messages in order, one at a time per pane", () => {
    let l = [o("a"), o("b"), o("c", "q")];
    expect(nextToSend(l, "p")?.id).toBe("a");
    l = outboxReducer(l, { t: "sending", id: "a" });
    expect(nextToSend(l, "p")).toBeNull();
    expect(nextToSend(l, "q")?.id).toBe("c");
    l = outboxReducer(l, { t: "sent", id: "a" });
    expect(nextToSend(l, "p")?.id).toBe("b");
  });
  it("keeps a failed message with its reason until retried", () => {
    let l = outboxReducer([o("a", "p", "sending")], { t: "failed", id: "a", error: "mac-mini didn't answer" });
    expect(l[0]).toMatchObject({ state: "failed", error: "mac-mini didn't answer" });
    expect(nextToSend(l, "p")).toBeNull();
    l = outboxReducer(l, { t: "retry", id: "a" });
    expect(nextToSend(l, "p")?.id).toBe("a");
  });
});
