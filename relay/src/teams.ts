// Teams inbox (docs/plans/teams-integration.md): Microsoft Graph posts change notifications to
// `/teams/<inbox>`, and the winfer that owns the inbox receives them over a WebSocket on the same
// path. winfer subscribes without message content and only IDs are passed on, never text.
import { DurableObject } from "cloudflare:workers";

const INBOX_RE = /^[A-Za-z0-9_-]{22}$/; // 16 bytes, base64url
const AUTH_RE = /^[A-Za-z0-9_-]{43}$/; // 32 bytes, base64url
const MAX_BODY = 256 * 1024;
const MAX_TOKEN = 4096;
const IDLE_MS = 30 * 24 * 60 * 60 * 1000;

const text = (body: string, status: number) =>
  new Response(body, {
    status,
    headers: { "content-type": "text/plain; charset=utf-8", "x-content-type-options": "nosniff" },
  });

const digest = (value: string) => crypto.subtle.digest("SHA-256", new TextEncoder().encode(value));

/** The secret Graph repeats in every notification. Both sides derive it from the inbox's auth
 * token, which itself never goes to Microsoft. */
export async function clientStateFor(auth: string): Promise<string> {
  return btoa(String.fromCharCode(...new Uint8Array(await digest(`winfer-teams-client-state:${auth}`))))
    .replace(/\+/g, "-")
    .replace(/\//g, "_")
    .replace(/=+$/, "");
}

const str = (v: unknown) => (typeof v === "string" ? v : undefined);

/** What winfer gets of a notification: IDs and times, whatever else Graph sent. */
export function pickFields(n: Record<string, unknown>) {
  return {
    subscriptionId: str(n.subscriptionId),
    subscriptionExpirationDateTime: str(n.subscriptionExpirationDateTime),
    tenantId: str(n.tenantId),
    changeType: str(n.changeType),
    lifecycleEvent: str(n.lifecycleEvent),
    resource: str(n.resource),
  };
}

export async function teamsRequest(request: Request, env: Env, inbox: string): Promise<Response> {
  if (!INBOX_RE.test(inbox)) return text("bad inbox", 400);
  if (request.method !== "POST" && !AUTH_RE.test(new URL(request.url).searchParams.get("auth") ?? "")) {
    return text("bad auth", 400);
  }
  const stub = env.TEAMS.get(env.TEAMS.idFromName(inbox));
  if (request.method !== "POST") return stub.fetch(request);
  // Read here rather than streamed on: the inbox may answer before it has read a body.
  const body = await readBody(request);
  return body === null ? text("too large", 413) : stub.fetch(request.url, { method: "POST", body });
}

/** The body as text, or null past `MAX_BODY`. It's read to the end either way: answering with some
 * of it unread breaks the connection for the request after it. */
async function readBody(request: Request): Promise<string | null> {
  if (!request.body) return "";
  const decoder = new TextDecoder();
  let size = 0;
  let out = "";
  for await (const chunk of request.body) {
    size += chunk.byteLength;
    if (size <= MAX_BODY) out += decoder.decode(chunk, { stream: true });
  }
  return size > MAX_BODY ? null : out + decoder.decode();
}

export class TeamsInbox extends DurableObject<Env> {
  constructor(ctx: DurableObjectState, env: Env) {
    super(ctx, env);
    this.ctx.setWebSocketAutoResponse(new WebSocketRequestResponsePair("ping", "pong"));
  }

  async fetch(request: Request): Promise<Response> {
    return request.method === "POST" ? this.receive(request) : this.listen(request);
  }

  /** winfer's side. The first connection claims the inbox; a newer one replaces the older. */
  private async listen(request: Request): Promise<Response> {
    const auth = new URL(request.url).searchParams.get("auth") ?? "";
    const stored = await this.ctx.storage.get<ArrayBuffer>("authHash");
    const presented = await digest(auth);
    const authorized = stored !== undefined && crypto.subtle.timingSafeEqual(stored, presented);

    if (request.method === "DELETE") {
      if (!authorized) return text("forbidden", 403);
      this.closeAll(4001, "revoked");
      await this.ctx.storage.deleteAlarm();
      await this.ctx.storage.deleteAll();
      return text("deleted", 200);
    }
    if (request.method !== "GET" || request.headers.get("Upgrade")?.toLowerCase() !== "websocket") {
      return text("expected websocket upgrade", 426);
    }
    if (stored !== undefined && !authorized) return text("forbidden", 403);
    if (stored === undefined) {
      await this.ctx.storage.put({ authHash: presented, stateHash: await digest(await clientStateFor(auth)) });
    }

    this.closeAll(4000, "replaced");
    const pair = new WebSocketPair();
    this.ctx.acceptWebSocket(pair[1]);
    await this.ctx.storage.setAlarm(Date.now() + IDLE_MS);
    pair[1].send(JSON.stringify({ t: "ready" }));
    return new Response(null, { status: 101, webSocket: pair[0] });
  }

  /** Graph's side: the validation request when a subscription is made, then notifications. */
  private async receive(request: Request): Promise<Response> {
    const listener = this.ctx.getWebSockets().find((ws) => ws.readyState === WebSocket.OPEN);
    const stateHash = await this.ctx.storage.get<ArrayBuffer>("stateHash");
    if (stateHash === undefined) return text("unknown inbox", 404);
    // Not a 2xx on purpose: Graph then tries again for up to 4 hours, so nothing is kept here.
    if (!listener) return text("not connected", 503);

    const token = new URL(request.url).searchParams.get("validationToken");
    if (token !== null) return token.length <= MAX_TOKEN ? text(token, 200) : text("bad token", 400);

    let value: unknown;
    try {
      value = (JSON.parse(await request.text()) as { value?: unknown } | null)?.value;
    } catch {
      return text("bad json", 400);
    }
    if (!Array.isArray(value)) return text("bad body", 400);

    const items = [];
    for (const n of value) {
      if (typeof n !== "object" || n === null || typeof n.clientState !== "string") continue;
      if (crypto.subtle.timingSafeEqual(stateHash, await digest(n.clientState))) items.push(pickFields(n));
    }
    if (items.length === 0) return text("forbidden", 403);
    try {
      listener.send(JSON.stringify({ t: "notifications", items }));
    } catch {
      return text("not connected", 503);
    }
    return text("", 202);
  }

  webSocketMessage(): void {
    // winfer only listens here.
  }

  webSocketClose(ws: WebSocket, code: number, reason: string): void {
    try {
      ws.close(code, reason);
    } catch {
      // already closed
    }
  }

  async alarm(): Promise<void> {
    if (this.ctx.getWebSockets().length > 0) {
      await this.ctx.storage.setAlarm(Date.now() + IDLE_MS);
      return;
    }
    await this.ctx.storage.deleteAll();
  }

  private closeAll(code: number, reason: string): void {
    for (const ws of this.ctx.getWebSockets()) {
      try {
        ws.close(code, reason);
      } catch {
        // already closing
      }
    }
  }
}
