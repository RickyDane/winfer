import { env, exports } from "cloudflare:workers";
import { describe, expect, it } from "vitest";
import { MODEL, type Runner, modelInput, readAsk } from "../src/decide";
import { DECISIONS_PER_HOUR, decideRequest } from "../src/teams";

const b64 = (n: number, fill: number) =>
  btoa(String.fromCharCode(...new Uint8Array(n).fill(fill))).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");

let seq = 0;
const newInbox = () => b64(16, ++seq);
const AUTH = b64(32, 7);

const ASK = {
  rules: "Only technical questions.",
  options: { agent: "technical", ignore: "nothing asked", user: "everything else" },
  projects: ["shop", "website"],
  earlier: [{ from: "Ada", text: "Hi" }],
  message: { from: "Ada", text: "Where is the tax rate?" },
};
const ANSWERS = {
  route: { choice: "agent", probabilities: { agent: 0.9, ignore: 0.04, user: 0.06 } },
  answer: { noul: 0.97 },
  expects: { noul: 0.95 },
  unsafe: { noul: 0.01 },
  quick: { noul: 0.8 },
  project: { choice: "shop", probabilities: { shop: 0.8, website: 0.2 } },
};

async function claim(inbox: string) {
  const res = await exports.default.fetch(`http://relay/teams/${inbox}?auth=${AUTH}`, { headers: { Upgrade: "websocket" } });
  res.webSocket!.accept();
}

/** Asks with a stand-in for the model; `seen` gets what it was asked. */
function ask(inbox: string, body: unknown, { auth = AUTH, run = async () => ({ result: { answers: ANSWERS } }) as unknown, seen = [] as unknown[] } = {}) {
  const AI: Runner = { run: (model, input) => (seen.push([model, input]), run()) };
  const request = new Request(`http://relay/teams/${inbox}/decide`, {
    method: "POST",
    headers: { authorization: `Bearer ${auth}` },
    body: typeof body === "string" ? body : JSON.stringify(body),
  });
  return decideRequest(request, { ...env, TEAMS: env.TEAMS, AI } as unknown as Env, inbox);
}

describe("teams decision", () => {
  it("answers the inbox's owner with the numbers only", async () => {
    const inbox = newInbox();
    await claim(inbox);
    const seen: unknown[] = [];
    const res = await ask(inbox, { ...ASK, extra: "dropped" }, { seen });
    expect(res.status).toBe(200);
    expect(await res.json()).toEqual({ route: { agent: 0.9, ignore: 0.04, user: 0.06 }, answer: 0.97, expects: 0.95, unsafe: 0.01, project: "shop", quick: 0.8 });
    expect(seen).toEqual([[MODEL, modelInput(readAsk(JSON.stringify(ASK))!)]]);
    expect(JSON.stringify(seen)).not.toContain("dropped");
  });

  it("asks nothing for strangers", async () => {
    const inbox = newInbox();
    const seen: unknown[] = [];
    expect((await ask(inbox, ASK, { seen })).status).toBe(403); // nobody's inbox
    await claim(inbox);
    expect((await ask(inbox, ASK, { seen, auth: b64(32, 8) })).status).toBe(403);
    expect((await ask(inbox, ASK, { seen, auth: "x" })).status).toBe(400);
    expect((await exports.default.fetch(`http://relay/teams/${inbox}/decide`)).status).toBe(405);
    expect(seen).toEqual([]);
  });

  it("takes only this question, in bounds", async () => {
    const inbox = newInbox();
    await claim(inbox);
    const long = (n: number) => "x".repeat(n);
    for (const bad of [
      "{",
      "null",
      {},
      { ...ASK, rules: "" },
      { ...ASK, options: { agent: "a", ignore: "b" } },
      { ...ASK, projects: Array(51).fill("p") },
      { ...ASK, earlier: Array(11).fill(ASK.message) },
      { ...ASK, message: { from: "Ada", text: long(4001) } },
      { ...ASK, message: "text" },
    ]) {
      expect((await ask(inbox, bad)).status, JSON.stringify(bad).slice(0, 80)).toBe(400);
    }
    expect((await ask(inbox, long(64 * 1024 + 1))).status).toBe(413);
  });

  it("says no more than that it failed", async () => {
    const inbox = newInbox();
    await claim(inbox);
    const quoting = await ask(inbox, ASK, { run: () => Promise.reject(new Error(ASK.message.text)) });
    expect([quoting.status, await quoting.text()]).toEqual([502, "no decision"]);
    expect((await ask(inbox, ASK, { run: async () => ({ answers: { ...ANSWERS, unsafe: {} } }) })).status).toBe(502);
    // A project that wasn't offered is none.
    const other = await ask(inbox, ASK, { run: async () => ({ answers: { ...ANSWERS, project: { choice: "secret" } } }) });
    expect(((await other.json()) as { project: unknown }).project).toBeNull();
  });

  it("stops at the hour's limit", async () => {
    const inbox = newInbox();
    await claim(inbox);
    const statuses = [];
    for (let i = 0; i <= DECISIONS_PER_HOUR; i++) statuses.push((await ask(inbox, ASK)).status);
    expect(statuses).toEqual([...Array(DECISIONS_PER_HOUR).fill(200), 429]);
  });
});
