# Winfer Connect protocol

winfer ⇄ winfer, mutual and end-to-end encrypted. Native app only (`native/crates/winfer-connect`, app glue in
`native/crates/winfer-app/src/{connect,connect_term}.rs` and `ui/{connect_ui,settings_connect}.rs`).
Plan and decisions: `docs/plans/winfer-connect.md`.

## Identity and storage

- `connect.json` in the data dir: `{enabled, discoverable, relayUrl?, instanceId, name?, hasPeers, lanPort?}`. `instanceId` is
  16 random bytes, base64url (22 chars), made on first start.
- Paired instances in the secret store (OS keychain, service `<identifier>.connect`, account `peers`; a JSON file when
  `WINFER_VAULT_FILE` is set): `[{peerId, name, kind: desktop|server, pairKey, createdAt, lastSeen?, notify,
  memory, vaults, lastAddr?, relayUrl?}]`. `relayUrl` is the relay the pairing met on, when it isn't this instance's own.
  `lastAddr` is where the peer last answered directly (`ip:port`).

## Frames

Every transport carries WebSocket frames, text unless both sides and the relay do better (below):

- `h.<base64url(JSON)>` — handshake and pairing messages, in the clear (no secrets in them).
- `<base64url(AES-256-GCM ciphertext+tag)>` — everything after the handshake. Plaintext byte 0 is `1` when more chunks
  of the same message follow, `0` on its last; the rest is a chunk (≤ 512 KiB) of a UTF-8 JSON message (≤ 64 MiB).

### Compact form

A peer whose `_ping` lists `compact` in `caps` reads two more things; without it (older versions) it gets the frames above.

- **Compact messages:** plaintext byte 0 has bit 1 (`2`) set, next to the `1` for more chunks. The message is then not JSON
  but (`winfer-connect/src/compact.rs`, the form shared with the phones in `src-tauri/src/mobile/compact.rs`): one byte (bit 0: compressed; bits 1-2: where the bytes were, `0` none, `1` `data`,
  `2` `value.data`), and the body: the JSON's length (u32 BE), the JSON without that field, and the field's base64 decoded.
  Without bytes the body is just the JSON. Compressed, the body is its size (u32 BE) and one zstd frame. Bodies under 256
  bytes and pictures and video (`browser.frame`, `device.frame`) aren't compressed. Every message is compressed by itself.
- **Binary frames:** the ciphertext as it is, without base64. On a direct connection always; on the relay only when its
  presence has `bin: true` (one from before closes the connection over them), else the same bytes go as base64url text.

Nonces are 4 zero bytes + a 64-bit big-endian counter per direction, starting at 0 for each handshake: a replayed,
dropped or reordered frame fails to open, and the side that sees that starts over.

## Keys

HKDF-SHA256, salt `"winfer-connect-v1"`, IKM = `pairKey` (32 bytes):

| info | length | use |
|---|---|---|
| `room` | 16 | relay room id (base64url) |
| `relay` | 32 | relay auth token (base64url) |
| `auth` | 32 | HMAC key of the version 1 handshake |

Pair links use the same with IKM = the link's one-time key and infos `pair-room`, `pair-relay`, `pair-auth`.

## Per-connection handshake

Fixed roles: the instance with the smaller `instanceId` (string order) is the initiator (I), the other the responder
(R). HMAC and SHA-256 parts are length-prefixed (u32 BE).

```
R → I  hs0                                         optional: "start a handshake" (R (re)connected)
I → R  hs1 {v:2, i: I, n: Ni(16), e: X25519 public(32), k: ML-KEM-768 public(1184)}
R → I  hs2 {v:2, i: R, n: Nr(16), e: X25519 public(32), c: ML-KEM-768 ciphertext(1088), m: HMAC(auth, "resp", Ni, Nr, I, R)}
I → R  hs3 {m: HMAC(auth, "init", Ni, Nr, I, R)}
       th = SHA256("winfer-connect-hs-v2", I, R, Ni, hs1.e, hs1.k, Nr, hs2.e, hs2.c)
keys   auth, i2r, r2i = HKDF(salt = th, ML-KEM secret ‖ X25519 secret ‖ pairKey, "auth" | "i2r" | "r2i")
```

A new `hs1` always restarts the responder. The initiator retries `hs1` every 5 s while the other side is present and no
channel is up.

The one-time keys make it post-quantum (hybrid: breaking it takes breaking X25519 and ML-KEM) and give it forward
secrecy: a `pairKey` found out later doesn't open recorded traffic. They don't replace the pairing: whoever has the
`pairKey` can still pose as that instance on new connections. That matters for LAN pairings, whose `pairKey` comes from
X25519 alone (below); a link pairing also mixes in the link's key.

### Version 1

Instances from before send no `e`, `k` and `c` and ignore them. An `hs1` without `k`, or an `hs2` without `c`, makes it
version 1: `auth` is the pairing's (see "Keys"), and `i2r`, `r2i` = HKDF(salt = Ni‖Nr, pairKey, …).

A responder that knows version 2 and answers an `hs1` without `k` ends `Nr` with the 8 bytes `winfer-2`. The proof covers
`Nr`, so an initiator that did send `k` and gets a valid version 1 answer ending like that knows the fields were stripped
on the way, and refuses it.

## Pairing

```
J → H  p0 {v:1, c: th1}                                                           th1 = SHA256(i, name, e, n of p1)
H → J  p2 {v:1, i, name, kind, e, n, m?: HMAC(linkAuth, "p2", th1, i, e, n)}
J → H  p1 {v:1, i, name, kind, e: X25519 public, n(16), m?: HMAC(linkAuth, "p1", i, e, n)}   H checks SHA256(p1) = c
       th = SHA256("winfer-connect-pair-v1", p1 fields, p2 fields); ss = X25519; salt = linkKey(or empty) ‖ th
       code = u32(HKDF(salt, ss, "sas")[0..4]) mod 10^6, shown "123 456"
       pairKey = HKDF(salt, ss, "pair"); confirmKey = HKDF(salt, ss, "confirm")
both   p3 {m: HMAC(confirmKey, "p3", own id)}         after the user compares the codes
either px {reason}                                    cancel
```

- **Link pairing:** the host makes `winfer-connect:#p=<base64url(JSON {v:1, k: linkKey, i, n, u: relay URL, x:
  expiry ms})>` (10 min). Both join the one-time room derived from `k` as role `peer`; the joiner sends `p0` when the
  relay reports 2 peers. The host deletes the room afterwards. A server joining with `winferd pair` confirms by itself.
- **LAN pairing:** the joiner dials the host's LAN port and opens with `lan {want: "pair"}`; the host shows an incoming
  request. Only when discoverable and not already pairing (else `px`). 2 min limit.

### Linking through another machine

Two machines paired with the same desktop pair without a code: that desktop (M) passes a one-time pair link on
(`winfer-connect/src/manager/intro.rs`). These messages go through the channels both have with M.

| message | from → to | |
|---|---|---|
| `machines` | all | `machines [{id, name, kind, up, ready}]`, `asks?`: the others the sender is paired with. Only a desktop lists any (to servers, too, so that their agents can name them); a server's is empty and says that it knows introductions, which `ready` passes on. `asks`: it can ask its user for an agent |
| `machines.get` | all | on every link up: send `machines` again |
| `machine.link` | S → M | `id`, `machine` (V), `link`: S's own pair link (5 min), `ask?` `{agent, thread, reason}`: an agent wants it, so M's user decides |
| `machine.approved` | M → S | `id`: M's user said yes; S takes the request back from the others it asked |
| `machine.approve` | S → M | `id`: S's user said yes there (desktops only) |
| `machine.join` | M → V | `id`, `machine` (S), `name`, `kind`, `link`: a server joins by itself, a desktop asks its user |
| `machine.linked` | V → M → S | `id`, `ok`, `error?`, `declined?`: the user said no |
| `machine.unlink` | S → M → V | `id`, `error?`, `declined?`: S doesn't wait anymore |

The pairing is the one over a link above, confirmed by both sides themselves; each also checks that the other claims the
instance id and the kind M named, so a server can't come out as a desktop. M is trusted: it learns no `pairKey` by passing
the link on, but as it has the link's key, a hostile M could pair in the other's place (it controls both already). V
doesn't replace a pairing it has. M refuses requests from servers without `ask` (agents have a shell
there) and links that aren't the requester's own; V joins only for a desktop it's paired with.

**An agent's request** (`link_machine {machine, reason}`, on servers and desktops): S sends `machine.link` with `ask` to
every desktop that knows V and `asks`, and each shows a dialog; S does, too, if it's a desktop. The first answer counts.
Nothing reaches V before the yes. The dialog shows the machines under the names M knows them by; `ask` is S's word, cut
to one line each, without control or text direction characters. After a no, M (and S) refuse these two machines for ten
minutes without asking, in either direction; the user can still link them in Settings. If linking fails, S isn't told
until the user closes the dialog, so they can try again with the same link while S waits (5 minutes in all). A server can't
send `machine.approve`: it has no user to speak for. A desktop V still asks its own user.

## Relay (`relay/`)

`GET /r/<room>?role=peer&inst=<instanceId>&auth=<token>` (WebSocket). Peer rooms hold two instances; a reconnecting
instance replaces its own old socket (`4000`), a third instance gets `429`, a room is either a mobile room or a peer
room (`409` otherwise). Presence: `{"t":"presence","peers":n,"bin":true}`; `bin`: binary frames are passed on, too. Ping/pong, 1 MiB frames, `DELETE` (revoke, `4001`)
and the 30-day idle cleanup as for mobile rooms.

An instance pings the relay every 10 s and connects again when nothing came for 25 s (more while an upload is under way,
at most 2 min), or for 5 s after the machine slept.

The TLS to it is post-quantum too (X25519MLKEM768, `winfer-connect/src/tls.rs`): it hides the room and its token.

## LAN

Each instance listens on a TCP port, picked by the OS once and then kept (`lanPort`; WebSocket, no TLS: frames are already encrypted) and, when
discoverable, advertises `_winfer-connect._tcp.local.` with TXT `i` (instance id), `n` (name), `k` (kind), `v=1`.
A connection opens with `h.{"t":"lan","v":1,"i":<caller>,"want":"link"|"pair"}`. For a paired instance the smaller id
dials (or whoever isn't advertising); the link prefers the LAN path while its handshake is up, pings every 5 s and
drops it after 3 missed pongs. The relay stays connected as the fallback (pings every 30 s). Every switch of the path
carrying traffic is an `Up` for the layers above, which resubscribe.

**Without mDNS** (a VPN such as Tailscale, a server with a public address): `_ping` on a new channel, and every one on the
relay, has `addrs`, the sender's IPv4 addresses with that port. The peer dials them all at once, as well as `lastAddr`; first
the side with the smaller id, after 45 s the other, too. Failed tries get rarer, down to one every 10 min. A connection to
an address outside this machine's own networks is `direct` instead of `lan` in the link's state. It carries traffic only
if it answers no slower than the relay (5 ms of slack), and video and pictures are sized as on the relay.

**Order:** what was sent over the relay just before a switch can arrive after what follows on the direct connection. So the
sender's last message on the relay is `_moved {n}`, its first on the new path `_here {n}` (only to peers with `compact`). The
receiver holds what comes after `_here` until `_moved` is in, the relay is gone, or 2 s have passed.

## Messages (inside the channel)

JSON, `t` = type. Requests carry `id`; replies echo it. Link internals: `_ping {ts, caps, addrs?}` (the first as soon as a
channel is up), `_pong {ts}`, `_moved`/`_here {n}`, `bye` (unpaired: the
other side forgets the pairing).

### Mirror (the mobile protocol)

A peer is a mobile device `connect:<peerId>` to the host's mobile bridge, so every request of
[docs/mobile/protocol.md](../mobile/protocol.md) works: `panes.get`, `thread.get`, `send`, `approve`, `decline`,
`interrupt`, `choose`, `config.get`, `models.get`, `pane.set`, `pane.new`, `pane.archive`, `pane.close`, `usage.get`, with the same
replies. A peer that sent `panes.get` gets the `panes`/`status` pushes the phones get. Panes that are themselves
other machines' (remote tiles) are left out. A chat that waits for the user to agree to a server
(`cloud_servers`) has a `request` of kind `approval` with `order`, the setup as its card shows it;
`approve`/`decline {paneId, order: <its id>}` answers it, and an `approve` without the id is refused. A thread's
`order` in `threads` is the same for its orchestrator, which isn't in the pane list. Only a phone or a desktop can approve one, not a server and
not an agent's `pane_action`. `connect.presence {active: true}` tells the other side the user is at this
machine (sent at most every 20 s while active), so it holds back its notifications for 2 min.

### Threads

Every machine shows the same threads: the machine a thread belongs to says what it is, the others copy it.

- `panes` has `threads`, the host's own threads (no copies, no terminals); `null` while it still reads its saved
  ones (wait for the push), missing from older versions (the peer then makes threads of the panes itself).
- Push `threads {threads}`: the whole list, whenever it changes (also when the host's window isn't drawn).
- A thread: `{key, title, main?, panes[], away[[machine, pane]], bucket: "ready"|"working"|"settled", settled?,
  archived, stage?, status, provider, model?, workspace, workspaceId, updated}`. `key` is `task:<id>` or `pane:<id>`,
  `panes` its sub-agents there, `away` its agents on other machines (listed in this thread everywhere, also on the
  machine they run on).
- `thread.settle {key, settled}`, `thread.archive {key, restore}`, `thread.close {key, keepAgents, removeWorktree?}` → `ack`, then the
  host pushes its list even if nothing changed. A working thread, or one that asks something, stays live.
- A thread or pane closed while its host is offline goes from the client at once. The client keeps the close (across restarts)
  and sends it after the host's next `panes`, if the thread or pane is still there; never with `removeWorktree`, as there may
  be new work in it by then.
- `removeWorktree: true` on `thread.close` and `pane.close` also deletes the closed agents' worktrees and branches there
  (ignored with `keepAgents`); the `ack` comes once they're gone, `ok: false` when one couldn't be removed. Only a host
  whose `panes` has `closesWorktrees: true` does this; an older one ignores the field and keeps them, so clients offer it
  for panes with a `worktreePath` on such a host only.
- `pane.convert {paneId}` turns the Claude Code, Codex or Antigravity session in a pane into a WinferCode chat: same pane,
  thread, worktree and conversation, another `provider`. The `ack` comes once the chat took its place, `ok: false` with the
  reason when it couldn't (the CLI then runs on). It stops a turn under way, so clients ask first. Only a host whose `panes`
  has `convertsPanes: true` does this. Whoever shows the pane gets `term.exit`, then the pane with its new `provider`, and
  attaches again.
- Only the owner settles idle threads, after its own hours.

### Terminals and chats

| t | from | fields |
|---|---|---|
| `term.attach` | client | `paneId`, `cols`, `rows` — starts the pane if it never ran; the client takes over its size |
| `term.snapshot` | host | `paneId`, `data` (base64: the last 1 MiB of output, 8 MiB for chat panes, cut at a line), `chat`, `provider` |
| `term.out` | host | `paneId`, `data` (base64), in order after the snapshot |
| `term.in` | client | `paneId`, `data` (base64) — written to the process as is |
| `term.resize` | client | `paneId`, `cols`, `rows` — the client sizes the pane until the host takes it back |
| `term.reclaim` | host | `paneId` — the host's tile took the size back |
| `term.detach` | client | `paneId` |
| `term.exit` | host | `paneId`, `code`, `gone?` |

A winfer code chat pane is a `winfer code --serve` process: its output is JSON lines, so the client runs the same
chat model on the replayed and live bytes and writes its commands as `term.in`. The host echoes `send`/`steer` as
`{"type":"user","text","images"}` and `approve`/`answer` as `{"type":"answered","id"}`: from a client's `term.in` to
its own view, the replay and the other clients (not the sender), and from its own composer to the replay and the
clients.

### Capabilities and Jarvis's memory

After a link comes up, a desktop sends each paired **desktop** `hello {caps}`; `caps` holds `memory` when memory sync is
switched on for that machine (Settings → WinferConnect, on by default). A peer that sends no `hello`, or one without `memory`,
is skipped. Switching it sends `hello` again. `winferd` servers are never offered memory and send no `hello`.

| t | from | fields |
|---|---|---|
| `hello` | desktop | `caps: ["memory"]` or `[]` |
| `mem.hello` | either | `stand {clocks: {machineId: {wallMs, counter, machineId}}}`: the newest revision seen from each origin; sent on receiving a `hello` with `memory` |
| `mem.delta` | either | `entries`, `tombstones`: what the receiver's stand lacks; answers `mem.hello`, and follows later changes |
| `mem.ack` | either | `stand`, `appliedEntries`, `appliedTombstones`, `conflicts` |

The receiver applies tombstones first; a deletion beats any change and tombstones are kept for good. The same entry
changed on both sides: a hand edit beats an automatic one, else the newer revision wins, and the other text is kept as a
conflict until the user picks one (Settings → WinferConnect). The suggestion buffer never leaves its machine. Messages are
sealed like all others. Code: `winfer-connect/src/caps.rs`, `winfer-core/src/memory/{sync,wire}.rs`.

### Secrets

Paired **desktops** can keep a plugin's vault (the Secrets plugin's) the same. Off by default, per machine (the Secrets
page, or Settings → WinferConnect; `vaults` in the stored peer), and only once **both** sides switched it on: until then
neither names nor values leave, and what comes is ignored. Servers never take part.

| t | from | fields |
|---|---|---|
| `vault.hello` | desktop | `on: [plugin ids]` it syncs with the receiver; when the link comes up or changes, and on switching |
| `vault.have` | either | `plugin`, `have {KEY: versions}`: the changes the sender has, deletions included; once both have it on |
| `vault.put` | either | `plugin`, `items: [{key, versions, gone?, updatedAt, meta, value?}]`: what the receiver lacks; answers `vault.have`, and follows later changes |

`versions` is `{machineId: Unix ms of its last change, always growing}`. The side whose versions include all of the
other's wins. Changed on both sides without knowing of each other: the same content merges, a change beats a deletion,
and otherwise both keep their own value until the user picks one on the Secrets page. The versions are kept next to the
names in the plugin's `vault.json`; values only in the keychain. Switching off or unpairing stops the syncing and
leaves what's there. Code: `winfer-core/src/vault_sync.rs`.

### Agent tools

`tool.call {id, name, args, caller}` → `tool.result {id, ok, text}`. Hosts (desktops and servers alike) run
`read_pane`, `send_to_pane`, `spawn_agent` (`args.workspace` = a workspace name, an error if there's none by that name;
default the first; `model`, `effort`; answers with the new pane's `machine:N`), `list_panes_all` (workspaces and panes
numbered across all workspaces) and `pane_action {pane, action: approve|decline|interrupt|archive|restore|close}`. `args.pane` is the
host's pane id or a number in the host's own `list_panes_all` order: callers pass the N of `machine:N` through, so
addresses never depend on a stale mirror. Clients time out after 30 s.

Agents see these as tools (both kinds of machine): `list_machines`, `link_machine` (see Linking through another machine), `list_remote_panes`, `spawn_remote_agent`,
`remote_pane_action`, `read_pane`/`send_to_pane` on `"<machine>:<n>"`, `list_reviews`, `review_action`, and for
workspaces `add_workspace`/`remove_workspace` (this machine; not the caller's own) and
`new_remote_workspace`/`remove_remote_workspace` (any paired machine: `tool.call` `add_workspace` (folder or clone, up
to 10 min) / `remove_workspace`; the folder stays). Desktops answer `fs.list`, `workspace.new`, `git.clone`,
`workspace.remove` and `server.key` like servers, so "New workspace on ‹machine›" works for both. Desktops also
have `machine_usage` (`usage.get`), `update_server`
(`server.update`), `update_machines` (see Updates), `pair_machine` (a link the desktop confirms by itself, joining a link, or nearby/address pairing that
the user confirms), `install_winfer_os` (makes a machine with WinferOS's installer and pairs it by such a link),
`cloud_servers` (orders a server at the user's Hetzner, Vultr or instabox account and does the same there, then `account.push` and `git.login`; the user confirms) and
`list_sign_ins`/`push_sign_in` (`account.push`). Not for agents: unpairing machines or phones.

### Servers and shared sign-ins

| t | from | fields |
|---|---|---|
| `server.update` | client | `channel?` (`stable`/`nebula`) → `ack {ok, version?, error?}`; the machine updates its winferd (or, with the `updates` cap, its desktop winfer) to the newest release on that channel (default: its own; a winferd's is the one its build is from) and restarts right after the ack |
| `updates.get` | client | `fresh?`, `channel?` (as in `server.update`), `osChannel?` (WinferOS's, if it's another one) → `updates {winfer: {version, channel, latest?, canUpdate, note?}, agents: [{id, name, current?, latest?, outdated, updatable}]}` |
| `provider.update` | client | `provider` (an agent id), `channel?` → `ack {ok, agent? (as in `updates`), error?}` once its CLI is updated (up to 10 min). A machine with WinferOS lists that as one of its agents, `winfer-os`, by `channel` (default: its own); updating it leaves its winferd, and so what runs there, alone |
| `fs.list` | client | `path` (`~` for home) → `fs {path, parent?, git, dirs: [{name, git}], truncated, error?}` |
| `file.call` | client | `op` (`list`, `stat`, `read_text`, `write_text`, `read_bytes`, `resolve`, `git_show`, `upload`), op fields → `ack {ok, value?, error?}` (remote file browsing, viewing, editing, diffing and link resolution in the desktop's Files side panel). `upload` (`key`, `name`, `offset`, `size` ≤ 100 MiB, `data` base64 ≤ 4 MiB decoded, `last`) → `{received, path?}`: a file attached to a chat that runs on that machine, sent in 2 MiB chunks; once `last` is in, `path` is where it is there and the chat's `send` names that path. Machines from before this answer `Unknown file op: upload`, shown as "needs a newer winfer" |
| `file.open` | server | `path`, `line?`, `workspaceId?` — asks connected desktops to open a file from this machine in their Files side panel (sent when a server agent calls `open_file`) |
| `workspace.new` | client | `path`, `name?` → `ack {ok, workspaceId}` (an existing workspace for that folder is reused) |
| `workspace.remove` | client | `workspaceId` → `ack {ok}`: its sessions close, the folder and worktrees stay (servers and desktops) |
| `git.clone` | client | `url`, `branch?`, `parent` → `ack {ok, workspaceId, path}` once cloned (into `parent/<repo>`) |
| `account.push` | either | `provider` (`claude`/`codex`/`agy`), `accountId` (the sender's), `label`, `parts` (named texts: Claude `credentials` and `account`, Codex `auth`, Antigravity `oauth`; one that's no use is refused, and so is a provider an older winfer doesn't know) → `ack {ok, accountId (the receiver's), label}` |
| `git.login` | desktop | `logins: [{url (`https://host[:port]`), user, secret, gh?}]`, `all?` (others given from here before go), `name?`, `email?` → `ack {ok, urls, error?}`; not `ok`: none of these logins is there now |
| `account.sync` | either | `accountId` (the receiver's), `parts`: a linked sign-in changed: a refresh, as Claude and Codex rotate their refresh tokens. Google doesn't, so each copy of an Antigravity one renews itself and only a new sign-in (another refresh token) is sent |
| `account.state` | either | `accountId` (the receiver's), `signedOut`: this side's copy of a linked sign-in is signed out (or back); the pusher shows "Signed out on ‹machine›" |

### Git logins

A desktop gives a paired machine the logins it uses for git (`git.login`), on the user's click (Settings → Accounts → Git
on other machines) or after they approved an agent's `push_git_login`. It takes the active account of each host the GitHub
CLI is signed in to, else what git's credential helper answers for the hosts of the repositories here. SSH keys never
leave a machine. Only a paired computer may send them: servers and phones are refused.

The receiver keeps one 0600 file per host in its data folder (`git/`) and a git config that `~/.gitconfig` includes:
it answers for those hosts and sends `git@host:` addresses over HTTPS (unless the machine has an SSH key of its own, in a
file, an agent or as its deploy key). The name and e-mail for commits (unless there are some) are in a second one, included
before everything else, so whatever is set there later wins. `gh` is signed in, too, unless it already is; accounts added
to it since stay. When a login can't be put in place, none of that message's stays there.

The sender notes what it sends before it goes out and confirms it with the `ack`. Every ten minutes it sends what changed
here or was never confirmed again (without `all`); a login it can't read just then stays, and one it got from another
machine itself isn't passed on. The machine that gave a login last owns it. An empty list with `all`, or unpairing, removes
everything.

### Usage on a server

A server polls its own sign-ins' limits (as the desktop polls its own) and reads its agents' logs for token history.
`usage.get {range?, refresh?, raw?}` → `usage {providers, now, tokens}`, the same answer the desktop gives its phone;
with `raw: true` also `raw: {snapshots, samples, accounts, rows}`, which a paired desktop's Usage page shows when that
server is picked ("This Mac ▾" next to the range).

### Limits shared between machines

A desktop asks each paired machine (servers and desktops) once a minute for `usage.get {limits: true, refresh?}` →
`usage {now, limits: {accounts: {id, provider, label, email?, who?}[], snapshots, samples}}`: that machine's own
signed-in accounts, never ones it got from others. `who` is the hashed identity of the sign-in (`accounts_sync::who`).
The desktop shows only the accounts it isn't signed in to itself (compared by `who`, else by email; one that can't be
told apart is left out), tagged with the machine: title-bar rings, usage popover, Settings → Usage and Accounts, the
phone's Limits, and `usage_status`. They are never used to start or move an agent (`winfer_core::usage_share`). A
machine that answers without `limits` is an older winfer, asked again every 30 minutes.

### Phones paired with a server

A phone can pair with a server directly (`winferd mobile pair` prints the QR code, or Settings → Mobile → Your servers
on a paired desktop sends `mobile.pair` → `mobile.pairing {deviceId, link, qrSvg, expiresAt}`). The phone speaks the
mobile protocol (docs/mobile/protocol.md) to the server, which answers it as it answers paired desktops; pushes go out
on every finish and question (no one sits at a server). Its phones' keys live in `vault.json` (0600) in its data folder.
A chat pane's `thread` and `request` come from the server's copy of the chat's events, as a desktop gives them; `approve`,
`decline`, `choose` and `send` answer what it waits on. Asking for an agent that isn't running starts it.
`config.get`, `models.get` and `pane.set` work as on a desktop (a chat's model and effort). A terminal agent's thread
is its transcript (the one its status line names; Codex's session log), else its screen.
The mirror's `server.phones` lists the phones (`[{deviceId, name, push}]`); a desktop sends `mobile.revoke {deviceId}`
to unpair one. `server.key` → `server.key {key}`: the server's ssh deploy key (made on first use, also
`winferd deploy-key`), which its git clones offer.

### Browser on another machine

Every workspace has the Chromium its agents drive (on a server, Debian's `chromium` in the image, else `WINFER_CHROME`
or the downloaded headless shell; run as root it gets `--no-sandbox`). Servers and desktops alike answer for theirs
(`native/crates/winfer-core/src/browser_host.rs`). A paired desktop's browser panel shows it under the id
`‹peer›|‹workspace›`: as a tab group after the workspace's own tabs when the workspace has a tile of that machine or
"Show its browser" was picked in its menu, and with the other groups in Overview. Frames are JPEG, each acknowledged
before the next is sent, so the frame rate follows the link (LAN or relay).

A server streams a tab's screencast at the size the desktop asks for. A desktop has its own panel, which has the
workspace's one screencast: it sends pictures of the tab instead, taken in a DevTools session of their own so that
taking one doesn't touch the page. Pictures are made smaller (to the width the watching panel shows) by winfer, never by
Chromium: its scaled screenshot gives the page another size and scale until it's taken, which a native view shows as
flicker and which puts clicks in the wrong place. They are as sharp as the screen of the machine the tab is on, at most.

**Whose size a watched tab has** (`src-tauri/src/browser/watched.rs`): that of whoever asked last. Asking is an `attach`,
a `resize`, or an agent sizing the page. When the one who has it leaves (`detach`, another tab, the link going down; an
agent letting go), it goes to the one who asked before, and with the last watcher gone back to the machine's own panel.
That panel shows a watched page fitted, from a stream (also where its pages are native views otherwise), and works as
ever; its own resizing doesn't take the size, but sizing the page there does (dragging its edge handles or
double-clicking them, zooming, the phone view), until a watcher asks again. A watcher whose size the page doesn't have is
told with `browser://viewport`, with `held: true` when another machine has it (it asks again once its user resizes the
panel; an agent's size it keeps), and with 0 × 0 when it has its own again. A `resize` to a size a desktop was just told
isn't asking: older ones answer that way, and two watchers would go on taking the size from each other. A desktop sends
a `resize` at most every 120 ms. A desktop on an older winfer keeps its own panel's size and tells that one.

Where pages are native views, an agent's size counts the same way while nobody watches: the panel shows the page fitted,
with its handles, until the agent lets go or the user takes the size back. A page the user sized (dragged, the phone view)
that the panel shows scaled down is held at that size too once an agent has used the tab: on a scaled native view its
clicks would miss, and its pictures show the page in a corner.

A desktop tells only of the workspaces in
its sidebar, and never passes on tabs it shows of other machines. One on an older winfer doesn't answer.

| t | from | fields |
|---|---|---|
| `browser.call` | watching desktop | `op`, `workspaceId` (the other machine's), op fields; with an `id`, answered by `ack {ok, value?, error?}`. `input` and `frameDone` come without one and aren't answered |
| `browser.frame` | the tab's machine | `attachId`, `data` (JPEG, base64), to the desktop that attached |
| `browser.event` | the tab's machine | `event` (a `browser://…` name), `payload` (with `workspace`, the workspace's name); to every paired desktop, but `browser://console`, `agent-pointer`, `file-chooser`, `picked` and `pick-error` only to those watching that workspace |

Ops: `list` (every open workspace browser: `[{workspaceId, workspace, tabs}]`), `status`, `install`, `open` (tabs,
starting the browser), `newTab {url}` (tab id), `closeTab`, `navigate {tab, url}`, `history {tab, delta}`,
`downloadCancel {id}`, `downloadRetry {url}` (downloads it through a tab of its own; the tab's id if a page came instead),
`attach {tab, viewport, attachId, quality?, maxFps?}`, `stream {attachId, quality?, maxFps?}` (fire-and-forget; `quality: null` returns to adaptive), `frameDone {attachId}`, `detach {attachId}`, `resize {tab, viewport}`,
`input {tab, method, params}` (applied in order), `certs {allow}`, `consoleClear`, `pickStart`/`pickCancel`/
`pickHover {tab, x, y}`, `selectProbe {tab, x, y}`, `selectPick {tab, index}`, `selection`, `imageAt {tab, x, y,
withData}`, `pasteImage {tab, data, mime}`. A desktop asks for `list` when a machine's link comes up; its tabs leave the
panel when it goes down.

### Devices (phones, emulators, iOS Simulators, agents' screens)

Any paired machine (desktop or server) answers for its Android devices and emulators (adb) and, on a Mac, its iOS
Simulators (`xcrun simctl`). A desktop's device panel picks the machine, then one of its devices
(`native/crates/winfer-core/src/devices.rs` hosts, `connect_devices.rs` watches). Android streams H.264 from scrcpy
(60 fps / 8 Mbit/s / 1280px on local & LAN, 30 fps / 2 Mbit/s / 1024px on relay, adapting in place when a link switches
between relay and LAN), else PNG screenshots; iOS Simulators stream hardware-encoded H.264 from CoreSimulator's
IOSurface via VideoToolbox (60 fps / 8 Mbit/s on local & LAN, 30 fps / 2 Mbit/s on relay) with live IndigoHID input,
falling back to `simctl` JPEG screenshots and AXe/idb when native frameworks aren't available. Each frame is
acknowledged with `frameDone` once drawn: when the in-flight window fills (8 on local/LAN, 4 on relay), further H.264
frames are dropped until the link catches up, then the encoder emits a fresh keyframe; a screenshot waits for the last
one's ack.

| t | from | fields |
|---|---|---|
| `device.call` | watcher | `op`, op fields; with an `id`, answered by `ack {ok, value?, error?}`. `input`, `frameDone` and `detach` come without one |
| `device.frame` | host | `streamId`, `codec` (`h264`, `jpeg` or `png`), `key` (a keyframe), `data` (base64) |
| `device.end` | host | `streamId`, `error`: the stream stopped (the device went away, the video ended) |

Ops: `list` (`{android: {adb, devices: [{serial, state, model, emulator, avd}], avds}, ios: {simctl, input, devices: [{udid,
name, state, runtime, booted}]}, screens?: [{id, name?, width, height, window?}]}`; `input` is the simulator input tool
there, `axe` or `idb`, or null; `screens` are the agents' private screens, see below), `host`
(`{form}`: what computer it is, for its icon: `laptop`, `desktop`, `imac`, `mac-studio`, `mac-mini` or `mac-pro`), `boot {platform,
device}` (an AVD name, started without a window on a server, or a simulator udid), `shutdown {platform, device}` (an
emulator's serial or a simulator udid; physical devices are refused), `attach {streamId, platform
(`android`/`ios`/`screen`), device (serial/udid/screen id), name}` (`{codec, live, input, inputTool?, width?, height?}`; `live`: touches
follow the pointer, else a press becomes a tap or swipe when it lifts; `input` false: view only), `frameDone {streamId}`,
`detach {streamId}`, and `input {streamId, kind, …}`, applied in order:

- `touch {action: down|move|up, x, y}`, `scroll {x, y, h, v}` (wheel notches; positive: right, up): points as
  fractions of the screen (0..1), so the watcher needn't know its size or rotation
- `key {key: enter|backspace|tab|escape|up|down|left|right}`, `text {text}`
- `button {button: back|home|recents|power}` (a simulator has home and power only)

An agent on a Linux server gets a private screen for apps with windows (`winferd screen`, `winfer-core/src/screens`): Xvfb
and openbox, named after its pane. Its stream is a JPEG for each change, at most 25 a second. Input is a mouse and a
keyboard: `move {x, y}` is the pointer without a button, `touch` takes `button` (`left`, `right` or `middle`), and `key`
any key with its modifiers (`ctrl+shift+t`, `F5`, `PageDown`). `shutdown` ends the screen and what runs on it; a screen
also ends with its pane, or once nobody used or watched it for 30 minutes while its agent isn't working.

Simulators take input through AXe (`brew install cameroncooke/axe/axe`) or idb on the Mac they run on. A machine's
streams end when the watcher's link goes down.

### Review on a server

When an agent on a server finishes work (its worktree has changes), the server makes a review of it: diff stats, a
summary written by an agent CLI installed there (`WINFERD_REVIEW_SUMMARY=codex|claude|off`), its test command and
conflicts with the base. Paired desktops get the list whenever it changes and after `panes.get`; merges run in the
server's merge queue, in the agent's worktree there.

| t | from | fields |
|---|---|---|
| `reviews` | server | `items: [{id, paneId, workspaceId, provider, title, prompt?, finishedAt, branch?, base?, dir, stats?, lastOutput, summary: {state, text?, error?}, tests: {state, run?: {command, ok, ms}, error?}, testCommand?, conflict?: {base, text}}]`, `queue: [{reviewId, branch, base, state (waiting/syncing/testing/merging/merged/conflict/failed), detail?, files}]` |
| `review.merge` | client | `reviewId`, `tests` (run them first) → `ack`; queued, progress comes in `reviews` |
| `review.tests` | client | `reviewId` → `ack`; the result comes in `reviews` |
| `review.diff` | client | `reviewId` → `review.diff {reviewId, diff, untracked, ahead, dirty, diffTruncated?, diffBytes?}` (Changes) |
| `review.screenshot` | client | `reviewId` → `review.screenshot {reviewId, data (JPEG data URL), url}`: the agent's dev server from the server's browser, once the review's `screenshot.state` is `done` (no download for it) |
| `review.history` | client | `query` → `review.history {records}`, the server's merges (History → the server's name) |
| `review.send` | client | `reviewId`, `text`: typed into the agent's pane; the review closes (a new one comes when it finishes again) |
| `review.resolve` | client | `reviewId`: asks the agent to merge its base in and resolve the queue's conflict |
| `review.discard` | client | `reviewId`: closes the pane, deletes the worktree and its branch |
| `review.dismiss` / `review.unqueue` / `review.clear` | client | `reviewId` (not for `clear`): drop the review / take it out of the queue / clear finished queue items |

A server's `panes` mirror carries `server: {version, latest, update, docker, os, arch, stats: {cpus, load, memTotal, memUsed, diskTotal, diskUsed, uptime}}`. Its panes carry `branch`: the branch of the pane's own worktree there (absent when it works in the project folder). Sign-ins are never logged
(`WINFER_CONNECT_TRACE` leaves `parts` out).
