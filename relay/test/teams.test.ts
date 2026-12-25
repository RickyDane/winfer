import { exports } from "cloudflare:workers";
import { describe, expect, it } from "vitest";
import { clientStateFor } from "../src/teams";

const b64 = (n: number, fill: number) =>
  btoa(String.fromCharCode(...new Uint8Array(n).fill(fill)))
    .replace(/\+/g, "-")
    .replace(/\//g, "_")
    .replace(/=+$/, "");

let seq = 100;
const newInbox = () => b64(16, ++seq);
const AUTH = b64(32, 7);
const WRONG = b64(32, 8);
const at = (inbox: string, query = "") => `http://relay/teams/${inbox}${query}`;

async function listen(inbox: string, auth = AUTH) {
  const res = await exports.default.fetch(at(inbox, `?auth=${auth}`), { headers: { Upgrade: "websocket" } });
  const ws = res.webSocket;
  if (!ws) return { status: res.status, ws: null, frames: [] as string[] };
  const frames: string[] = [];
  ws.addEventListener("message", (e) => void frames.push(String(e.data)));
  ws.accept();
  await expect.poll(() => frames.length).toBe(1);
  expect(JSON.parse(frames[0])).toEqual({ t: "ready" });
  return { status: res.status, ws, frames };
}

const post = (inbox: string, body: unknown, query = "") =>
  exports.default.fetch(at(inbox, query), { method: "POST", body: typeof body === "string" ? body : JSON.stringify(body) });

const RESOURCE = "chats('19:a@unq.gbl.spaces')/messages('1')";

describe("teams inbox", () => {
  it("passes on IDs only, never content or the secret", async () => {
    const inbox = newInbox();
    const { frames } = await listen(inbox);
    const clientState = await clientStateFor(AUTH);
    const res = await post(inbox, {
      value: [{
        subscriptionId: "s", tenantId: "t", changeType: "created", resource: RESOURCE, clientState,
        resourceData: { id: "1", body: "secret text" }, encryptedContent: { data: "secret text" },
      }],
    });
    expect(res.status).toBe(202);
    await expect.poll(() => frames.length).toBe(2);
    expect(JSON.parse(frames[1])).toEqual({
      t: "notifications",
      items: [{ subscriptionId: "s", tenantId: "t", changeType: "created", resource: RESOURCE }],
    });
    expect(frames[1]).not.toContain("secret text");
    expect(frames[1]).not.toContain(clientState);
  });

  it("drops notifications with a wrong or missing client state", async () => {
    const inbox = newInbox();
    const { frames } = await listen(inbox);
    expect((await post(inbox, { value: [{ clientState: "nope", resource: RESOURCE }, { resource: RESOURCE }] })).status).toBe(403);
    const mixed = { value: [{ clientState: "nope", resource: "bad" }, { clientState: await clientStateFor(AUTH), resource: RESOURCE }] };
    expect((await post(inbox, mixed)).status).toBe(202);
    await expect.poll(() => frames.length).toBe(2);
    expect(JSON.parse(frames[1]).items).toEqual([{ resource: RESOURCE }]);
  });

  it("answers Graph's validation request as plain text", async () => {
    const inbox = newInbox();
    await listen(inbox);
    const res = await post(inbox, "", `?validationToken=${encodeURIComponent("Validation: a b+<c>")}`);
    expect(res.status).toBe(200);
    expect(res.headers.get("content-type")).toContain("text/plain");
    expect(await res.text()).toBe("Validation: a b+<c>");
  });

  it("refuses unknown inboxes, and asks Graph to retry while winfer is away", async () => {
    const inbox = newInbox();
    expect((await post(inbox, { value: [] })).status).toBe(404);
    const { ws } = await listen(inbox);
    ws!.close(1000, "bye");
    await expect.poll(async () => (await post(inbox, { value: [] })).status).toBe(503);
  });

  it("belongs to whoever claimed it", async () => {
    const inbox = newInbox();
    await listen(inbox);
    expect((await listen(inbox, WRONG)).status).toBe(403);
    expect((await exports.default.fetch(at(inbox, `?auth=${WRONG}`), { method: "DELETE" })).status).toBe(403);
    expect((await exports.default.fetch(at(inbox, `?auth=${AUTH}`), { method: "DELETE" })).status).toBe(200);
    expect((await post(inbox, { value: [] })).status).toBe(404);
  });

  it("rejects malformed requests", async () => {
    const inbox = newInbox();
    await listen(inbox);
    expect((await post(inbox, "{")).status).toBe(400);
    expect((await post(inbox, "null")).status).toBe(400);
    expect((await post(inbox, "x".repeat(256 * 1024 + 1))).status).toBe(413);
    expect((await post("short", { value: [] })).status).toBe(400);
    expect((await exports.default.fetch(at(inbox, "?auth=x"))).status).toBe(400);
  });
});
