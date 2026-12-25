// Teams spike (docs/plans/teams-integration.md, phase 0): signs in as the user, receives chat
// messages through the relay, fetches each one and answers when you type a reply and press Enter.
// Needs Node 22 or newer, no packages. Tokens stay in memory. See README.md.
import { createHash, randomBytes } from "node:crypto";
import { createServer } from "node:http";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

const SCOPES = "openid profile offline_access User.Read Chat.Read ChatMessage.Send";
// Teams subscriptions last at most 60 minutes; without a lifecycle URL Graph wants no more than that.
const LIFETIME_MS = 55 * 60_000;
const RENEW_MS = 40 * 60_000;

const sha = (s) => createHash("sha256").update(s).digest("base64url");
/** As `clientStateFor` in relay/src/teams.ts. */
export const clientStateFor = (auth) => sha(`winfer-teams-client-state:${auth}`);

/** The chat and message of a notification's `resource`, or null for anything else. */
export function parseResource(resource) {
  const m = /^chats\('([^'/?#]+)'\)\/messages\('([^'/?#]+)'\)$/.exec(resource ?? "");
  return m && { chat: m[1], message: m[2] };
}

/** Why a message must not go further, or null: the rules that come before any model. */
export function skipReason(msg, me) {
  if (msg.messageType !== "message") return "system message";
  if (msg.deletedDateTime) return "deleted";
  if (!msg.from?.user) return "not from a person";
  if (msg.from.user.id === me) return "own message";
  return null;
}

/** A message's text for the terminal: no markup and no control characters. */
export function plain(body) {
  let s = body?.content ?? "";
  if (body?.contentType === "html") {
    s = s.replace(/<br\s*\/?>|<\/(p|div|li)>/gi, "\n").replace(/<[^>]*>/g, "");
    const named = { lt: "<", gt: ">", quot: '"', nbsp: " ", "#39": "'", amp: "&" };
    s = s.replace(/&(lt|gt|quot|nbsp|#39|amp);/g, (_, n) => named[n]);
  }
  return s.replace(/[\u0000-\u0009\u000b-\u001f\u007f-\u009f]/g, "").trim();
}

const HINTS = {
  AADSTS65001: "Consent is missing.",
  AADSTS65004: "Consent was declined.",
  AADSTS90094: "This tenant wants an admin's approval.",
  AADSTS90095: "This tenant wants an admin's approval (request workflow is on).",
  AADSTS50194: "The app is single-tenant: register it as multi-tenant, or pass --tenant.",
};
const explain = (text) => Object.entries(HINTS).find(([code]) => text.includes(code))?.[1] ?? "";

async function signIn({ login, tenant, clientId }) {
  const verifier = randomBytes(48).toString("base64url");
  const state = randomBytes(24).toString("base64url");
  const base = `${login}/${tenant}/oauth2/v2.0`;
  let redirect;
  const code = await new Promise((resolve, reject) => {
    const server = createServer((req, res) => {
      const q = new URL(req.url, "http://localhost").searchParams;
      if (q.get("state") !== state) return void res.writeHead(404).end();
      res.writeHead(200, { "content-type": "text/plain", connection: "close" }).end("Done. You can close this tab.");
      server.close();
      const error = q.get("error_description") ?? q.get("error");
      if (q.get("code")) resolve(q.get("code"));
      else reject(new Error(`Sign-in failed: ${explain(error ?? "")} ${error}`));
    });
    server.on("error", reject);
    server.listen(0, "127.0.0.1", () => {
      redirect = `http://localhost:${server.address().port}`;
      const query = new URLSearchParams({
        client_id: clientId, response_type: "code", redirect_uri: redirect, response_mode: "query", scope: SCOPES,
        state, code_challenge: sha(verifier), code_challenge_method: "S256", prompt: "select_account",
      });
      console.log(`\nOpen this to sign in:\n${base}/authorize?${query}\n`);
    });
  });

  let tokens;
  const request = async (body) => {
    const res = await fetch(`${base}/token`, { method: "POST", body: new URLSearchParams({ client_id: clientId, scope: SCOPES, ...body }) });
    const json = await res.json();
    if (!res.ok) throw new Error(`Token request failed: ${explain(json.error_description ?? "")} ${json.error_description ?? json.error}`);
    tokens = { refresh: json.refresh_token ?? tokens?.refresh, access: json.access_token, until: Date.now() + (json.expires_in - 300) * 1000 };
  };
  await request({ grant_type: "authorization_code", code, redirect_uri: redirect, code_verifier: verifier });
  return async () => {
    if (Date.now() > tokens.until) await request({ grant_type: "refresh_token", refresh_token: tokens.refresh });
    return tokens.access;
  };
}

function graphClient(root, token) {
  return async (method, path, body) => {
    const res = await fetch(`${root}${path}`, {
      method,
      headers: { authorization: `Bearer ${await token()}`, ...(body && { "content-type": "application/json" }) },
      body: body && JSON.stringify(body),
    });
    const text = await res.text();
    if (!res.ok) throw Object.assign(new Error(`${method} ${path.split("?")[0]}: ${res.status} ${text.slice(0, 600)}`), { status: res.status });
    return text ? JSON.parse(text) : null;
  };
}

/** Stays connected to the inbox; `ready` resolves at the first connection. */
function openInbox(url, onItems) {
  let stopped = false;
  let ws;
  const ready = new Promise((resolve, reject) => {
    let first = true;
    const connect = () => {
      let ping;
      ws = new WebSocket(url);
      ws.onmessage = (e) => {
        if (e.data === "pong") return;
        const frame = JSON.parse(e.data);
        if (frame.t === "notifications") onItems(frame.items);
        if (frame.t !== "ready") return;
        ping = setInterval(() => ws.send("ping"), 30_000);
        if (!first) console.log("Relay: connected again.");
        first = false;
        resolve();
      };
      ws.onclose = (e) => {
        clearInterval(ping);
        if (stopped) return;
        if (first) return reject(new Error(`Relay: couldn't connect (${e.code}). Does it have the /teams route?`));
        console.log(`Relay: connection lost (${e.code}), trying again in 3 s.`);
        setTimeout(() => !stopped && connect(), 3000);
      };
    };
    connect();
  });
  return { ready, close: () => ((stopped = true), ws.close()) };
}

async function main() {
  const { values: o } = parseArgs({
    options: {
      "client-id": { type: "string" },
      relay: { type: "string", default: "https://winfer-staging.danehub.com" },
      tenant: { type: "string", default: "organizations" },
      // For the local test against a stand-in for Microsoft (test.mjs).
      login: { type: "string", default: "https://login.microsoftonline.com" },
      graph: { type: "string", default: "https://graph.microsoft.com" },
    },
  });
  if (!o["client-id"]) throw new Error("Pass --client-id <Entra application ID>. See README.md.");

  const token = await signIn({ login: o.login, tenant: o.tenant, clientId: o["client-id"] });
  const v1 = graphClient(`${o.graph}/v1.0`, token);
  const me = await v1("GET", "/me?$select=id,displayName");
  console.log(`Signed in as ${plain({ content: me.displayName })}.`);

  const inbox = randomBytes(16).toString("base64url");
  const auth = randomBytes(32).toString("base64url");
  const relay = o.relay.replace(/\/+$/, "");
  const hook = `${relay}/teams/${inbox}`;
  const seen = new Set();
  let replyTo = null;

  const onItem = async (item) => {
    if (item.lifecycleEvent) return console.log(`Graph: ${item.lifecycleEvent}`);
    const id = parseResource(item.resource);
    if (!id) return console.log("Skipped a notification with an unknown resource shape.");
    if (seen.has(item.resource)) return console.log("Skipped: duplicate.");
    seen.add(item.resource);
    const arrived = Date.now();
    const msg = await v1("GET", `/chats/${encodeURIComponent(id.chat)}/messages/${encodeURIComponent(id.message)}`);
    const skip = skipReason(msg, me.id);
    const push = ((arrived - Date.parse(msg.createdDateTime)) / 1000).toFixed(1);
    const timing = `push after ${push} s, fetched in ${Date.now() - arrived} ms`;
    if (skip) return console.log(`Skipped: ${skip} (${timing}).`);
    const from = plain({ content: msg.from.user.displayName ?? "someone" });
    replyTo = { chat: id.chat, from };
    console.log(`\n${from}: ${plain(msg.body)}\n  (${timing})\nType a reply to ${from} and press Enter to send it as you:`);
  };
  const listener = openInbox(`${hook.replace(/^http/, "ws")}?auth=${auth}`, (items) => {
    for (const item of items) onItem(item).catch((e) => console.error(String(e.message)));
  });
  await listener.ready;
  console.log("Relay: connected.");

  let sub = null;
  const subscribe = async () => {
    const body = {
      changeType: "created", notificationUrl: hook, resource: `/users/${me.id}/chats/getAllMessages`,
      includeResourceData: false, clientState: clientStateFor(auth), expirationDateTime: new Date(Date.now() + LIFETIME_MS).toISOString(),
    };
    let graph = v1;
    let version = "v1.0";
    const made = await v1("POST", "/subscriptions", body).catch((e) => {
      if (e.status !== 400) throw e;
      console.log(`v1.0 refused the subscription, trying beta. ${e.message}`);
      graph = graphClient(`${o.graph}/beta`, token);
      version = "beta";
      return graph("POST", "/subscriptions", body);
    });
    sub = { id: made.id, graph };
    console.log(`Subscribed to all your chats (${version}) until ${made.expirationDateTime}. Waiting for a message; Ctrl+C ends it.`);
  };
  await subscribe();
  const renew = setInterval(async () => {
    const expirationDateTime = new Date(Date.now() + LIFETIME_MS).toISOString();
    try {
      await sub.graph("PATCH", `/subscriptions/${sub.id}`, { expirationDateTime });
      console.log(`Subscription renewed until ${expirationDateTime}.`);
    } catch (e) {
      console.log(`Renewal failed, subscribing again. ${e.message}`);
      await subscribe().catch((e) => console.error(e.message));
    }
  }, RENEW_MS);

  const input = createInterface({ input: process.stdin });
  input.on("line", async (line) => {
    if (!line.trim()) return;
    if (!replyTo) return console.log("Nothing to reply to yet.");
    const { chat, from } = replyTo;
    replyTo = null; // one reply per message; a failed send isn't repeated, it could post twice
    try {
      await v1("POST", `/chats/${encodeURIComponent(chat)}/messages`, { body: { contentType: "text", content: line } });
      console.log(`Sent to ${from}.`);
    } catch (e) {
      console.error(`Not sent, or unclear. Check in Teams. ${e.message}`);
    }
  });

  let ending = false;
  const end = async () => {
    if (ending) return;
    ending = true;
    clearInterval(renew);
    await sub.graph("DELETE", `/subscriptions/${sub.id}`).then(() => console.log("Subscription removed."), (e) => console.error(e.message));
    listener.close();
    await fetch(`${hook}?auth=${auth}`, { method: "DELETE" }).catch(() => {});
    process.exit(0);
  };
  process.on("SIGINT", end);
  process.on("SIGTERM", end);
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch((e) => {
    console.error(e.message);
    process.exit(1);
  });
}
