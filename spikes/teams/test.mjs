// Runs the spike against the real relay code (a local `wrangler dev`) and a stand-in for
// Microsoft's sign-in and Graph. Start the relay first, see README.md:
//   node --test spikes/teams/test.mjs
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { createServer } from "node:http";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { parseResource, plain, skipReason } from "./spike.mjs";

const RELAY = process.env.RELAY ?? "http://localhost:8787";

test("resource, rules and text", () => {
  assert.deepEqual(parseResource("chats('19:a_b@unq.gbl.spaces')/messages('16')"), { chat: "19:a_b@unq.gbl.spaces", message: "16" });
  for (const bad of [undefined, "", "teams('x')/channels('y')/messages('z')", "chats('a')/messages('b')/../me", "chats('a/b')/messages('c')"]) {
    assert.equal(parseResource(bad), null);
  }
  const msg = { messageType: "message", from: { user: { id: "you" } } };
  assert.equal(skipReason(msg, "me"), null);
  assert.equal(skipReason(msg, "you"), "own message");
  assert.equal(skipReason({ messageType: "message", from: { application: {} } }, "me"), "not from a person");
  assert.equal(skipReason({ messageType: "systemEventMessage", from: null }, "me"), "system message");
  assert.equal(plain({ contentType: "html", content: "<p>a &amp;lt; b</p><p>c\u001b[31m</p>" }), "a &lt; b\nc[31m");
});

/** Microsoft, as far as the spike can tell. */
function standIn() {
  const log = { sent: [], subscriptions: [], deleted: 0, challenge: null };
  const messages = {
    1: { messageType: "message", from: { user: { id: "me" } }, body: { contentType: "text", content: "mine" } },
    2: { messageType: "message", from: { user: { id: "ana", displayName: "Ana" } }, body: { contentType: "html", content: "<p>Is the build <b>green</b>?</p>" } },
  };
  const server = createServer(async (req, res) => {
    const url = new URL(req.url, "http://x");
    let raw = "";
    for await (const c of req) raw += c;
    const json = (status, body) => res.writeHead(status, { "content-type": "application/json" }).end(JSON.stringify(body));
    if (url.pathname.endsWith("/token")) {
      const verifier = new URLSearchParams(raw).get("code_verifier");
      const ok = createHash("sha256").update(verifier ?? "").digest("base64url") === log.challenge;
      return ok ? json(200, { access_token: "at", refresh_token: "rt", expires_in: 3600 }) : json(400, { error: "invalid_grant" });
    }
    if (req.headers.authorization !== "Bearer at") return json(401, {});
    if (url.pathname === "/v1.0/me") return json(200, { id: "me", displayName: "Me" });
    if (url.pathname === "/v1.0/subscriptions") {
      const body = JSON.parse(raw);
      const check = await fetch(`${body.notificationUrl}?validationToken=a%20b%2Bc`, { method: "POST" });
      if (check.status !== 200 || (await check.text()) !== "a b+c") return json(400, { error: "validation" });
      log.subscriptions.push(body);
      return json(201, { id: "sub", expirationDateTime: body.expirationDateTime });
    }
    if (url.pathname === "/v1.0/subscriptions/sub" && req.method === "DELETE") return log.deleted++, res.writeHead(204).end();
    const m = /^\/v1\.0\/chats\/([^/]+)\/messages(?:\/(\d+))?$/.exec(url.pathname);
    if (m && req.method === "POST") return log.sent.push({ chat: decodeURIComponent(m[1]), ...JSON.parse(raw) }), json(201, {});
    if (m) return json(200, { createdDateTime: new Date().toISOString(), ...messages[m[2]] });
    json(404, {});
  });
  return new Promise((resolve) => server.listen(0, "127.0.0.1", () => resolve({ log, server, url: `http://127.0.0.1:${server.address().port}` })));
}

test("sign in, receive, reply, clean up", { timeout: 30_000 }, async () => {
  const ms = await standIn();
  const child = spawn(process.execPath, [fileURLToPath(new URL("spike.mjs", import.meta.url)), "--client-id", "app", "--relay", RELAY, "--login", ms.url, "--graph", ms.url]);
  let out = "";
  child.stdout.on("data", (d) => (out += d));
  child.stderr.on("data", (d) => (out += d));
  const until = async (re) => {
    for (let i = 0; i < 100; i++) {
      const m = re.exec(out);
      if (m) return m;
      await new Promise((r) => setTimeout(r, 100));
    }
    assert.fail(`never saw ${re} in:\n${out}`);
  };
  try {
    const authorize = new URL((await until(/http\S+\/authorize\?\S+/))[0]);
    const q = authorize.searchParams;
    ms.log.challenge = q.get("code_challenge");
    const back = q.get("redirect_uri").replace("localhost", "127.0.0.1");
    assert.equal((await fetch(`${back}/?code=x&state=forged`)).status, 404);
    await fetch(`${back}/?code=x&state=${q.get("state")}`);
    await until(/Subscribed to all your chats \(v1\.0\)/);

    const sub = ms.log.subscriptions[0];
    assert.equal(sub.includeResourceData, false);
    assert.equal(sub.resource, "/users/me/chats/getAllMessages");
    const notify = (id, clientState = sub.clientState) =>
      fetch(sub.notificationUrl, {
        method: "POST",
        body: JSON.stringify({ value: [{ clientState, changeType: "created", resource: `chats('19:c@unq.gbl.spaces')/messages('${id}')` }] }),
      }).then((r) => r.status);
    assert.equal(await notify(2, "forged"), 403);
    assert.equal(await notify(1), 202);
    await until(/Skipped: own message/);
    assert.equal(await notify(2), 202);
    await until(/Ana: Is the build green\?/);
    assert.equal(ms.log.sent.length, 0, "nothing goes out before Enter");

    child.stdin.write("Yes, all green\n");
    await until(/Sent to Ana/);
    child.stdin.write("again\n");
    await until(/Nothing to reply to yet/);
    assert.deepEqual(ms.log.sent, [{ chat: "19:c@unq.gbl.spaces", body: { contentType: "text", content: "Yes, all green" } }]);

    const exited = new Promise((r) => child.on("exit", r));
    child.kill("SIGINT");
    assert.equal(await exited, 0);
    assert.equal(ms.log.deleted, 1);
    assert.equal(await notify(2), 404, "the inbox is gone");
  } finally {
    child.kill("SIGKILL");
    ms.server.closeAllConnections();
    ms.server.close();
  }
});
