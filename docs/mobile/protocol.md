# winfer mobile protocol (v1)

Phone PWA ⇄ Cloudflare relay ⇄ winfer desktop. Relay forwards opaque ciphertext; only desktop + phone hold the key.

One Cloudflare Worker (`relay/`) serves both:
- the PWA static assets (built from `mobile/`) at `/`
- the WebSocket relay at `/r/<roomId>`

Default host: `https://winfer.danehub.com` (also reachable at `https://winfer-mobile.t6mpknwd4z.workers.dev`) (desktop setting `mobile.relayUrl`).

## Pairing

Desktop generates per phone:
- `roomId` — 16 random bytes, base64url (no padding)
- `key` — 32 random bytes, base64url
- `deviceId` — 8 random bytes, base64url

Pair link (QR): `https://<host>/#p=<base64url(JSON)>` with JSON
`{"v":1,"r":roomId,"k":key,"d":deviceId,"n":"<desktop name>"}`.
The fragment never reaches the server. Desktop stores `{deviceId, roomId, key, name, createdAt, lastSeen, pushSubscription?}` in the OS keychain (one JSON blob, account `mobile-devices`). Pair links expire: desktop accepts the first `hello` within 10 min of creation, after which the device is marked `paired`; unpaired entries older than 10 min are dropped.

## Key derivation

HKDF-SHA256, salt = UTF-8 `"winfer-mobile-v1"`, IKM = `key` (32 bytes):
- `authToken` = HKDF(info=`"auth"`, 32 bytes) → base64url
- `encKey`    = HKDF(info=`"enc"`, 32 bytes) → AES-256-GCM key

## Relay

`GET /r/<roomId>?role=desktop|phone&auth=<authToken>` with `Upgrade: websocket`.

- One Durable Object per `roomId` (`idFromName(roomId)`).
- First successful connection stores `sha256(authToken)` in DO storage; later connections must match, else `403`.
- At most 1 desktop socket (new one replaces old) and 8 phone sockets per room.
- Frames are WebSocket messages, text or (see "Compact form") binary. Max 1 MiB.
  - Ciphertext frame: `base64url(nonce[12] || AES-GCM ciphertext+tag)` — desktop → all phones; phone → desktop. Never sent back to sender.
  - Control frame (relay → client only, plaintext JSON, starts with `{`): `{"t":"presence","desktop":bool,"phones":n,"bin":true}` sent on connect and whenever presence changes. `bin`: binary frames are passed on (a relay from before closes the connection over them).
- Keepalive: clients send the literal text `ping`; relay answers `pong` (handled without waking the DO). Neither is forwarded.
  The desktop pings every 10 s and connects again when nothing came for 25 s (more while it's still sending, at most 2 min),
  or for 5 s after it slept. The phone pings after 15 s of silence and connects again without an answer in 15 s; in 5 s when
  the app comes back to the front or the phone back online.
- Clients ignore ciphertext they cannot decrypt.
- `roomId` must be exactly 22 base64url chars, `authToken` exactly 43, else `400`.
- `DELETE /r/<roomId>?auth=<authToken>` wipes the room (used on revoke).
- Close codes: `4000` replaced by a newer desktop socket, `4001` room revoked (phone should drop the pairing; desktop should not reconnect).
- Idle rooms with no sockets are deleted after 30 days (DO alarm).

## Compact form

A side that reads it lists `compact` in `caps`: the phone in every message it sends as JSON, the desktop in `welcome`. The
other then writes it; without it (older versions) messages stay JSON in text frames.

- **Plaintext:** one byte (bit 0: compressed; bits 1-2: where the message's bytes were, `0` none, `1` `data`, `2`
  `value.data`; JSON starts with `{`, so the two can't be mixed up), then the body: the JSON's length (u32 BE), the JSON
  without that field, the field's base64 decoded. Without bytes the body is just the JSON. Compressed, the body is its size
  (u32 BE) and a raw deflate stream. Bodies under 256 bytes, `panel.frame` and `upload` aren't compressed.
- **Frame:** `nonce[12] || ciphertext+tag` as a binary message where presence has `bin`, else base64url text as before.
- Everyone in a room gets the desktop's frames, so it writes JSON as long as one phone (an old tab) sends JSON without
  `caps`, until the room had no phone. Both sides go by what they last got, so either can be replaced by another version.

`test-vectors.json` (`compact`) has messages in both forms. Code: `src-tauri/src/mobile/{relay,compact}.rs`,
`mobile/src/{connection,compact}.ts`. Between machines the same form is compressed with zstd (docs/connect/protocol.md).

## Messages (plaintext inside encryption)

JSON object, `t` = type. Requests carry `id` (string); replies echo it.

### phone → desktop

| t | fields | reply |
|---|---|---|
| `hello` | `device` (deviceId), `ua` | `welcome` + `panes` |
| `panes.get` | | `panes` |
| `thread.get` | `paneId`, `limit?` (default 200) | `thread` |
| `send` | `paneId`, `text`, `files?` (`{key, name}[]`: files sent with `upload` first; the machine adds them to the text as `@"path"` mentions; one that didn't arrive fails the message) | `ack` |
| `upload` | `paneId` or `workspaceId` (routes it; ignored), `key` (32 hex chars, one per file), `name` (only its last component is kept, cleaned), `offset`, `size` (≤ 100 MiB), `data` (standard base64, ≤ 384 KiB decoded so a frame stays under 1 MiB), `last` | `ack` + `received`. Chunks go in order; offset 0 starts the file over. Saved to `<user cache>/winfer/uploads/<key>/<name>` (only this user may read it) (removed after 3 days). Machines from before this answer `unknown request upload` (or "That agent is gone.") |
| `approve` / `decline` / `interrupt` | `paneId`, `order?` (the id of `request.order`, a server the chat wants to order: `approve` is refused without it) | `ack` |
| `choose` | `paneId`, `option` (an option's `n`), `text?` (answer for a "Type something" row) | `ack` |
| `config.get` | `paneId` | `config` (`models: {id, name, detail?, efforts[]}[]`; empty unless the pane is a winfer code chat) |
| `models.get` | `provider` (an id from `providers`) | `models` (`provider`, `models: {id, name, detail?, efforts[]}[]`, `defaultModel?`, `defaultEffort?`, `defaultEfforts?`) |
| `pane.set` | `paneId`, `model?` (a model `id`), `effort?` (one of that model's `efforts`), `mode?` (feature `mode`: an id from `config.modes`), `ultracode?` (feature `ultracode`) | `ack` |
| `pane.new` | `workspaceId`, `provider?` (an id from `providers`; default: the desktop's default agent), `text?` (first message), `model?`, `effort?`, `mode?` (WinferCode chats: a `Mode` id), `worktree?` (feature `start.worktree`: `true` new worktree, `false` current branch; absent: the project's setting), `files?` (feature `start.files`: `{key, name}[]` sent with `upload` first; one that didn't arrive fails the request) | `ack` + `paneId` |
| `usage.get` | `range?` (`24h`/`7d`/`30d`/`90d`) | `usage` (`providers`, `tokens?`, `now`; feature `usage.accounts` adds `autoSwitch` and `accounts[].active`; `accounts[].machine` names the paired machines an account is on when the desktop isn't signed in to it) |
| `pane.archive` | `paneId`, `restore?` (default `false`: archive; `true`: restore from archive) | `ack` |
| `pane.close` | `paneId`, `removeWorktree?` (`true`: also delete the pane's worktree and branch; only where `panes` has `closesWorktrees`) | `ack` (with `removeWorktree`: once it's gone) |
| `pane.convert` | `paneId` (a Claude Code, Codex or Antigravity session; only where `panes` has `convertsPanes`): it goes on as a WinferCode chat in the same pane. The phone doesn't offer it yet | `ack` (once the chat took its place) |
| `push.subscribe` | `subscription` (PushSubscription JSON) | `ack` |
| `push.unsubscribe` | | `ack` |

### desktop → phone

| t | fields |
|---|---|
| `welcome` | `id`, `desktop` (name), `version`, `vapidPublicKey` (base64url, uncompressed P-256), `server?`, `features?: string[]` (see "Features"), `caps?: string[]` (see "Compact form"), `pushCategories?: string[]`, `pushPrefs?: Record<string, boolean>` |
| `panes` | `id?`, `panes: Pane[]` (every workspace's, in desktop order), `workspaces: {id, name, active}[]`, `providers: {id, name}[]` (installed agents), `defaultProvider`, `theme?: {id, mode, ui}` (the desktop's themes.json entry; the phone wears its colors), `compactTools?: boolean` (desktop's compact tool calls setting, default true) — the whole mirror; sent on `panes.get` and whenever panes come, go or move, or workspaces or agents change |
| `status` | `pane: Pane`, `silent?` (pushed whenever a pane's status/message/request changes; `silent: true` for other changes such as a new title, which never push a notification) |
| `thread` | `id?` (absent for live updates), `paneId`, `messages: Message[]`, `source` (`claude`/`codex`/`opencode`/`winfer`/`screen`) |
| `ack` | `id`, `ok`, `error?` |
| `error` | `id?`, `error` |

```ts
type AgentStatus = "idle" | "working" | "needs-input" | "done" | "error";
interface Pane {
  id: string; title: string; workspace: string; workspaceId: string; archived: boolean;
  // Went quiet and was settled (by itself or the user), and is not working or asking now; absent on older desktops. Home tasks carry the same flag.
  settled?: boolean;
  provider: string | null;
  // The model spec it runs on right now ("claude/opus"), for its logo; absent or null: unknown.
  // A `winfer` agent shows that model's logo, any other agent its own.
  model?: string | null;
  status: AgentStatus; message: string | null; updatedAt: number; // ms epoch
  request: {
    kind: "approval" | "question"; text: string;
    // Numbered choices under the question (Claude Code / winfer code pickers). Typing `n` into
    // the pane picks one; "Type something." rows then take `text` + Enter.
    options?: { n: number; label: string; detail?: string }[];
  } | null;
  reply: string | null; // last assistant reply when done
  config?: { model: string; label: string; effort: string; efforts: string[]; mode?: string; yolo?: boolean; cwd?: string | null; branch?: string | null } | null; // winfer code chats only, Home's too (null until it runs: `thread.get` starts it)
  cwd?: string | null; worktreePath?: string | null; // relative file links in its text start from its worktree, else its folder
}
interface Message {
  id: string; role: "user" | "assistant" | "tool" | "notice"; // also "bg", "thinking" (see mobile/src/protocol.ts)
  text: string;           // markdown for assistant, tool = one-line summary
  tool?: string;          // tool name for role=tool
  ts: number | null;      // ms epoch
  state?: "running" | "done" | "failed"; // tools: from the session (Claude: tool_result /
                          // <task-notification>; Codex: *_call_output; winfer code: saved state)
  background?: boolean;   // tools: a background shell or subagent, which outlives its call
  kind?: "compact" | "microcompact" | "account"; // notice (winfer code): compaction, micro-compaction, account change at a usage limit
  media?: { kind: "image"; caption?: string; alt?: string } | { kind: "html"; title?: string; height?: number }; // tools: a finished `show_image` / `show_html`; fetch its content with `media`
  images?: { name: string | null }[]; // user (feature `pictures`): its attached pictures by position (null: pasted); fetch with `media {toolId: id, image: n}`
  report?: Report;        // tools: a `visualize` call's validated report (see mobile/src/protocol.ts); the phone draws it as charts/tables instead of a tool row
}
```

## Features (v1 extensions)

`welcome.features` lists the extensions a machine answers. Everything below is optional both ways:
a desktop without a feature leaves its fields out and answers its requests `unknown request …`;
a phone hides what its machine's `welcome` doesn't list (with several machines, per machine), and
ignores fields it doesn't know. A new phone talking to an older desktop sees no `features` and
behaves as before; an older phone ignores the new fields and never sends the new requests.

| feature | what |
|---|---|
| `pr` | `Pane.pr?: {number, title, url, state: "open"\|"draft"\|"merged"\|"closed", checks: "passed"\|"running"\|"failed"\|null} \| null`: the pull request of the thread's branch (the one checked out in its worktree or folder, else the one its worktree was made with; never `main`/`master`/`develop`), from the desktop's `gh pr list` cache (`az repos pr list` for Azure DevOps, without checks) (refreshed every 2 min while the sidebar shows or a phone is connected) |
| `mode` | `config.modeId` (`ask`, `auto-edit`, `plan`, `yolo-plan`, `yolo`; the last two are shown as "Autopilot plan" / "Autopilot": the ids and the `config.yolo` flag keep their old names on the wire, `pane.set`/`pane.new` also take `autopilot-plan` / `autopilot`, and a phone maps the "Yolo" labels of older desktops to "Autopilot"), `config.modes: {id, label, hint}[]`; `pane.set {mode}` changes a WinferCode chat's mode |
| `ultracode` | `config.ultracode` (on), `config.ultracodeOk` (the model supports it); `pane.set {ultracode: bool}` |
| `start.worktree` | `pane.new {worktree}` (and `mode`, `attachments` as `send`'s) |
| `pictures` | `Message.images` and `media {path}` / `media {toolId, image}`: the pictures in a thread's text (see Media). Servers (winferd) list it too |
| `start.files` | `pane.new {files}`: uploads that go with the first message (a WinferCode chat's attachments; for other agents `@"path"` mentions in the text). Servers (winferd) list it too |
| `form` | `request.form?: {id, offset, questions: {header, question, options: {label, detail?}[], multi}[]}` on a question that is part of a form (WinferCode chats and `ask_user`): the questions from `offset` on. The phone steps through them (Back / Skip / Next, answers kept on the phone) and sends `answer {paneId, formId, answers: string[]}` once, one per question in `questions`; `""` skips one (the agent reads `(skipped)`). `ack ok:false` when the form is gone. `choose` keeps working, one question at a time |
| `plan` | `Pane.plan?: {text, status: "pending"\|"in_progress"\|"completed"\|…}[] \| null`: the agent's todo list (WinferCode chats) |
| `stats` | `Pane.stats?: {in, out, cached (% of input from cache), tps \| null, ms \| null, live} \| null`: the running or last turn's tokens and speed (WinferCode chats), sent at most every 3 s while a turn streams |
| `changes` | `changes.get {paneId}` → `changes {paneId, branch, base, files: {path, kind: "M"\|"A"\|"D", add, del, binary?}[], add, del}` (merge-base with the base branch to the working tree, untracked files included; read off the UI thread); `changes.diff {paneId, path}` → `diff {paneId, path, diff, cut?}` (that file's unified diff, at most 256 KB) |
| `usage.accounts` | `usage.autoSwitch` (move an agent to its next account at a limit) and `accounts[].active` (the account new sessions use); `usage.set {autoSwitch: bool}` → `ack` |
| `machines` | `machines.get` → `machines {on, items: {id, name, server, online, via: "lan"\|"direct"\|"relay"\|null, rttMs, lastSeen, system?, version?, update?, cpu? (%), memory? ([used, total] bytes), disk?, threads?, working?, waiting?}[]}`: the machines paired with this one through WinferConnect (`on`: it's switched on), which the phone asks for every 10 s while it shows them. Servers (winferd) list it too, without the fields after `lastSeen`. Not answered to paired machines |
| `settle` | `thread.settle {key, settled}` → `ack`: settles a thread, or brings it back (`false`). `key` is `pane:<id>` or `task:<id>`. One that works or asks stays live. Servers (winferd) list it too; there an agent another one started settles that one's whole thread |
| `cloud` | `cloud.call`: the cloud servers of Settings → Integrations (Hetzner, Vultr, instabox), see "Cloud servers" |
| `push.prefs` | `welcome.pushCategories` (`needs`: approvals and questions, `ready`: finished, `error`), `welcome.pushPrefs` (this phone's, unset kinds on); `push.prefs {prefs: {needs?, ready?, error?}}` → `ack` with `value` (all of them). The push sender skips a phone for kinds it turned off. Handled by the relay side, so servers (winferd) list it too |

### Cloud servers

Feature `cloud`: Settings → Integrations → Hetzner, Vultr and instabox, on the phone. One request, `cloud.call {op, provider?, name?, …}`,
answered with `ack {ok, value?, error?}`; with several machines the phone says which one it asks. Not for paired machines, so an
agent on one can't order with it. winferd doesn't have it. The types are in mobile/src/protocol.ts (`CloudData`, `CloudServer`, `CloudOffers`).

The phone shows the price, the sign-ins and what a deletion does before the user taps, so the desktop doesn't ask again. What was shown
comes along: an order that costs more than `monthly` by now is refused, sign-ins that aren't in `logins` aren't sent, and nothing is done to
a server whose id isn't `server` anymore.

| op | fields | value |
|---|---|---|
| `get` | `refresh?` (a provider to ask again now), `provider?` and `name?` (the server whose page is open) | `CloudData`: every provider with its servers. `id`, `linked`: its WinferConnect id and its peers'; the phone lists computers linked that way as one, each server (by `server`) once. `looked`: the server that was named, also if its order failed and there is none (`null`: nothing is known of it). The phone asks every 10 s, and every 2 s while something is under way |
| `connect` | `provider`, `key` or `secret` (the name of one of `secrets`) | once the key was tried |
| `disconnect` | `provider` | refused while there are servers winfer made |
| `limit` | `provider`, `n` | how many servers there may be now |
| `offers` | `provider`, `size?` and `place?` (picked before) | `CloudOffers`: sizes, locations and prices, with what's usual picked |
| `order` | `provider`, `name`, `size`, `place`, `pause`, `channel`, `monthly` (the price shown), `logins` (the sign-ins shown) | `{name}` once it's under way; `get` tells how it goes |
| `quote` | `provider`, `name`, `server?` (its id) | `{about, update, logins}`: what an update or another setup does |
| `setup` | as `quote`, and `logins` | once it's under way |
| `logins`, `wake`, `delete` | `provider`, `name`, `server?` | once it's under way; `CloudServer.failed` says if a wake or a deletion failed |
| `folders`, `open` | as above, `path` | `{path, parent, dirs: {name, git}[], truncated}`; `{workspace, name}` of the folder as a workspace there. These and the next ones need the server connected (`up`) |
| `clone` | as above, `path` (the folder it goes into), `url` | `{workspace, name, path}` once it's cloned: up to 10 min |
| `key` | as above | `{key}`: its deploy key, for private repositories |
| `pair` | as above | `{link}`: pairs the phone with the server itself |

### Transcripts

Feature `transcripts`: what the desktop transcribed in the background (its Transcripts page), its recorder, and
recordings made on the phone. One request, `transcripts.call {op, …}`, answered with `ack {ok, value?, error?}`; with
several machines the phone says which one it asks. Not for paired machines. winferd doesn't have it.

| op | fields | value |
|---|---|---|
| `list` | `query?` (words that must all occur) | `{items: Item[], recording: {tid, held?, stopping} \| null, cant?}`: newest first, at most 100. `held`: why nothing is heard at the moment. `cant`: why the desktop can't record (its speech model isn't downloaded, the microphone is muted) |
| `get` | `tid`, `from?` (paragraph number) | `Item` + `{from, paragraphs: {at, text}[], next \| null, summary: {style, text} \| null, actions: string[], failed?}`: at most 200 paragraphs from `from` on; `next` is the number to go on from |
| `start` / `stop` | | as `list`. The desktop's microphone; it shows that it's running |
| `summarize` | `tid`, `style?` (`smart`, `minutes`, `actions`, `brief`) | the answer comes at once, the summary once `making` is over |
| `rename` / `delete` | `tid`, `title` | |
| `thread` | `tid`, `workspaceId`, `text` (a question, or a to-do from `actions`), `provider?` | `ack` + `paneId`: an agent started with the text and the transcript's file |
| `add` | `key` (16 to 32 of `a-z0-9`, one per recording), `started` (ms epoch), `from`, `segments: {at, text}[]` (`at`: ms since `started`; at most 500), `ended?` (ms epoch, with the last ones) | `{tid, have}`: the segments the desktop has, which is the next `from`. Sending some again adds nothing twice. `gone: true`: deleted on the desktop, stop sending |

`Item`: `{tid, name, started, durationMs, live, making, part, summarized}` (`live`: the desktop is recording it, `making`: its
summary is being written, `part`: `[n, of]` while a long one's parts are being read for it, else `null`).

The desktop tells its phones `transcripts {tid \| null}` (no `id`) at most once a second when something about them changed
(`tid`: the one being recorded); a phone showing them asks again.

On the phone itself the browser recognizes the speech, which on most phones means that the audio goes to its maker
(Apple, Google); the desktop only gets text. A web app can't listen in the background: recording pauses while the phone is
locked or another app is in front. What was heard is kept on the phone until the desktop has it.

### Home and its tasks

The desktop app's Home orchestrator is a `Pane` with `home: true` (id `winfer-conductor`, `workspaceId: ""`), part of `panes` when WinferCode is installed. winferd has none.

Its `tasks?: HomeTask[]` are the ones the desktop's Home panel lists, in its order: open ones first, newest first, then merged and cancelled ones kept for a week; at most 12. A change to them comes as a silent `status` of the Home pane. Absent: an older desktop (or tasks not loaded yet); `[]`: no tasks.

`HomeTask`: `{id, number, goal, name?, stage, workspace, workspaceId?, summary, mode, panes: string[], orchestrator?, orchestratorState?, machine: string | null, remotePane: string | null, updatedAt}`
- `stage`: `planning`, `running`, `checking`, `needs-you`, `ready`, `merged`, `failed` or `cancelled`
- `mode`: `light` (one agent or a few), `fork` (own orchestrator) or `remote`
- `panes`: ids of its agent panes on this desktop that still exist
- `orchestrator` / `orchestratorState` (fork tasks only; absent on older desktops): the task orchestrator's pane id (`home-task-<id>`) and its live `{status, message, request, reply, config, background, updatedAt}`. Phone requests (`thread.get`, `send`, `choose`, `approve`, `decline`, `interrupt`, `config.get`, `pane.set`, `bg.stop`, `pane.close`) accept `paneId: "home-task-<id>"` directly; open forks resume on demand and stream live `thread` updates while watched.
- remote tasks: `machine` is the paired machine's name, `remotePane` its orchestrator's pane id there. A phone also paired with that machine can open it; this desktop can't relay it.

Phone handles frames strictly in arrival order and re-requests `panes.get` every 20 s while visible. A `thread.get` for a live winfer code pane leases direct in-memory transcript updates for 60 s, coalesced over 50 ms. The phone renews every 15 s and reloads on status changes, reconnection and foregrounding. Other providers are polled every second while working or running background tools, otherwise every 15 s. Sends render optimistically, survive stale snapshots until their transcript echo arrives, and roll back on delivery failure.

## Side panel

The phone's Panel tab reaches the desktop's side panel per workspace: its browser, the device mirror (Android, and a
Mac's iOS Simulators), terminals and
files (native desktop: `ui/mobile_panel.rs`). Requests answer with `ack {ok, value?, error?}`; requests sent without
an `id` (input, frame acks) aren't answered. Any request renews the phone's lease; a phone silent for 45 s loses its
streams (terminal output, frames).

| t | fields | value |
|---|---|---|
| `panel.get` | `workspaceId` | `{workspaceId, name, root, terminals: [{id, title, provider, side, running}]}`: the side terminal `side-terminal-<workspaceId>` first, then the workspace's terminal panes (not chats) |
| `term.attach` / `term.in` / `term.resize` / `term.detach` | as in Winfer Connect (docs/connect/protocol.md, "Terminals and chats"); `paneId` may be a side terminal, which starts if it never ran | streamed: `term.snapshot` (the last 256 KiB, from a line), `term.out`, `term.exit`, `term.reclaim` |
| `browser.call` | `op`, `workspaceId`, op fields | per op |
| `android.call` | `op`, op fields, `workspaceId?` (ignored by the desktop; a phone paired with several machines routes by it) | per op |
| `files.call` | `op`, op fields | per op |
| `panel.frameDone` | `seq`, `feed?` (`browser` / `android`: which machine's frames it acknowledges) | — |

Browser ops: `state {retry?}` → `{workspaceId, ready, needsInstall, installing, error, tabs: [{id, url, title, favicon}], active, others}`
(starts the workspace's browser; `others`: `[{workspaceId, name, tabs, active}]`, the machine's other workspaces with tabs),
`tabs` → `{all: [{workspaceId, name, tabs, active}]}` (every workspace with tabs, starting no browser: the phone's
"All workspaces"), `install`, `select {tab}` (the desktop panel shows it too), `watch {tab, maxWidth}`,
`unwatch`, `input {tab, method, params}` (CDP `Input.dispatchMouseEvent` / `dispatchKeyEvent` / `insertText`, page CSS
pixels), `newTab {url?}` → tab id, `closeTab {tab}`, `navigate {tab, url}` (typed text becomes a URL or search),
`history {tab, delta}` (-1 back, 1 forward, 0 reload).

Device ops (`android.call`, frames as feed `android`, for iOS Simulators too): `state` → `{loaded, adb,
devices: [{serial, state, model, emulator}], avds, ios: {simctl, devices: [{udid, name, runtime, state, booted}]} | null,
current, starting, error, mirror: {serial, mode: scrcpy|stream|live|screenshots, error, showing, live, input?}}`
(`current`, `starting` and `mirror.serial` name a simulator by udid; `ios` is a Mac's, absent from older desktops;
`input: false` is a simulator that can only be watched), `watch {maxWidth}` (the mirror runs while a phone or the panel
shows it), `unwatch`, `select {serial}` (adb serial or udid), `startAvd {name}`, `startSim {udid}` (boots it),
`touch {kind: down|move|up, x, y}` (fractions of the screen; scrcpy and simulators play them live, else they become a tap
or swipe), `scroll {x, y, v}`, `key {code}` (Android keycodes; on a simulator home, power (locks), enter, delete, tab
and arrows work), `text {text}`.

Files ops (only paths in a workspace's folder or its agents' worktrees, or open in the viewer): `docs {workspaceId}` →
`{root, docs, groups, active}` (every file open in the viewer, as `groups: [{id, name, docs, here}]` by project — this
workspace's first, then the others and "Other files" — and `docs` all of them in that order), `list {workspaceId, dir?}` → `{root, dir, entries: [{name, dir,
size, modified?}]}`, `read {path}` → `{path, kind: text|markdown|image|binary|large, text? | mime + data (base64)?, size, modified}`
(text up to 400 KB, images up to 480 KB), `write {path, text, expected}` → `{modified}` (refused when the file changed
since `expected`), `comment {path, afterLine, body, expected}` (adds `<!-- @user: body -->` after the line), `open {path}`
(in the desktop's viewer, without switching its panel), `close {path}`, `download_stat {path}` → `{name, size, mime,
modified}` (files up to 512 MB), `download_chunk {path, offset, len}` → `{data (base64), offset, size, eof}` (`len` capped
at 256 KB so a chunk fits a relay frame; the phone saves the reassembled Blob via `<a download>`, and draws a `.pdf` from it with pdf.js). Every op sends
`workspaceId`; for a paired machine's workspace the desktop answers `docs`, `list`, `read` (with `readOnly: true`) and
downloads over Connect's `file.call` (`list`/`stat`/`read_bytes` with `root`, so that machine rejects `..` and symlink
escapes too); `write`/`comment` are refused there.

Media: `media {paneId, toolId, vars: [name, value][], dark}` (`toolId` is the row's `id`; `vars` the phone's theme: bg, fg,
muted, accent, border, panel, card, good, warn, bad, font, mono) → `{t: "media", kind: "image", mime, data (base64)}` (a
picture over ~380 KB is scaled down and sent as a JPEG, so it fits one frame) or `{t: "media", kind: "html", html, title?,
height?}` (the page with the theme and the sandbox's CSP in it; the phone shows it in `<iframe sandbox="allow-scripts"
srcdoc>`). `ack ok:false` when the call is gone or its content is kept on another machine (a paired machine's chat).
Pictures in the text (feature `pictures`): `media {paneId, toolId, image: n}` is the nth of a user message's `images`;
`media {paneId, path}` a picture file one of the thread's messages names (a markdown image's source, an `@"path"`
mention), absolute or relative to the chat's folder. A path no message names is refused. Same reply as for an image row.

Frames: one watch per phone (watching another replaces it). `panel.frame {feed: browser|android, seq, data (JPEG,
base64), width, height, workspaceId?, tab?}`: `width`/`height` are the page's viewport in CSS pixels (browser) or the
screen's pixels (Android), what taps map to. The next frame goes once the phone acks `seq` (or after 4 s); JPEG quality
follows how long acks take. Browser frames are screenshots of the tab's viewport (a still page repeats every 5 s);
`panel.error {feed, error}` when the tab can't be shown.

## Push

Desktop holds a VAPID P-256 keypair (keychain, account `mobile-vapid`) and sends Web Push (RFC 8291 aes128gcm, RFC 8292 VAPID, `TTL: 3600`, `Urgency: high`) directly to each device's subscription on transitions to `done`, `needs-input`, `error` — throttled to 1 per pane per 5 s, and only to phones that didn't turn that kind off (`push.prefs`). Only while the user is away from the desktop: no winfer window is focused, or one is but had no key, click or scroll for 60 min (the webview reports input via `mobile_activity`, at most every 20 s). VAPID `sub` = `mailto:noreply@winfer.dev`.

Payload JSON: `{"title":"<pane title>","body":"<message or status>","paneId":"…","status":"…"}`.
The service worker shows it and opens `/#/pane/<paneId>` on click. `404`/`410` from the push service → drop that subscription.
