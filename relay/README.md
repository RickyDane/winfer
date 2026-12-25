# winfer relay

Cloudflare Worker that serves the mobile PWA (`../mobile/dist`) and relays `/r/*` websocket rooms
(Durable Object `Room`). Protocols: `docs/mobile/protocol.md`, `docs/connect/protocol.md`.
`/teams/*` (Durable Object `TeamsInbox`) passes Microsoft Graph's Teams notifications on to winfer:
IDs only, nothing stored. Used by the spike in `spikes/teams` so far.

```sh
pnpm install
pnpm test               # vitest in workerd
pnpm deploy             # PROD: winfer.danehub.com — build ../mobile first
```

## Staging

A separate Worker (`env.staging` in `wrangler.jsonc`) with its own `Room` namespace, so its rooms never
mix with prod:

- https://winfer-staging.danehub.com
- https://winfer-mobile-staging.t6mpknwd4z.workers.dev

```sh
pnpm deploy:staging     # builds ../mobile, then wrangler deploy --env staging
```

### Pointing the app at staging

No rebuild needed; the desktop app takes a relay URL in Settings:

- **Settings → Mobile → Relay URL**: set `https://winfer-staging.danehub.com`, then pair the phone again
  (the QR/link opens the PWA from that relay). Phones paired on prod lose contact until you clear the
  field (empty = back to prod, `https://winfer.danehub.com`).
- **Settings → Connect → Relay URL** (machine ⇄ machine): same URL; new pairings meet there, existing
  ones stay on the relay they were paired on.
