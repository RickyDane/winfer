# Teams spike

Phase 0 of [`docs/plans/teams-integration.md`](../../docs/plans/teams-integration.md): does a Teams message reach a desktop
through the relay, and can the user answer it as themselves? No model and no agent yet.

`spike.mjs` signs you in, subscribes to your chats, prints each incoming message with its delay, and sends a reply only
when you type one and press Enter. Tokens stay in memory. Ctrl+C removes the subscription and the inbox.

## Set up (once)

1. **A work or school tenant.** Personal Teams accounts don't work. Without one:
   - [Microsoft 365 Business Basic](https://www.microsoft.com/en-us/microsoft-365/business/microsoft-365-plans-and-pricing):
     one-month trial, asks for a credit card and renews unless cancelled. Pick the version *with* Teams.
   - [Microsoft 365 Developer Program](https://learn.microsoft.com/en-us/office/developer-program/microsoft-365-developer-program-faq):
     free sandbox, only for some members (for example with a paid Visual Studio subscription).

   Create a second user in it, with a Teams license, to write to you. Without the admin role that user also shows
   whether signing in needs an admin.
2. **Entra app** at [entra.microsoft.com](https://entra.microsoft.com) → App registrations → New registration:
   - Accounts in any organizational directory (multi-tenant).
   - Redirect URI: *Public client/native*, `http://localhost`.
   - API permissions → Microsoft Graph → Delegated: `User.Read`, `Chat.Read`, `ChatMessage.Send`, `offline_access`.
   - No client secret. Copy the *Application (client) ID*.
3. **Relay on staging** (its own Worker, production isn't touched): deployed on 2026-12-25; after changes run
   `cd relay && pnpm deploy:staging`.

## Run

```sh
node spikes/teams/spike.mjs --client-id <application id>
```

Then have someone write to you in Teams. Your own messages are received but skipped.

## What to write down

- Does sign-in work without an admin? In your own tenant and in one with Microsoft's default consent policy.
- Does the subscription work on `v1.0`, or does the spike fall back to `beta`?
- The delay it prints (it also contains any difference between your clock and Microsoft's).
- Is it renewed after 40 minutes?
- What happens after sleep, and do messages from a short disconnection arrive late through Graph's retries?

## Test without Microsoft

Runs the spike against the real relay code and a stand-in for sign-in and Graph:

```sh
cd relay && pnpm install && mkdir -p ../mobile/dist && pnpm dev   # leave running
node --test spikes/teams/test.mjs                                 # in another shell, from the repo root
```
