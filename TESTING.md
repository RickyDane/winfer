# winfer — manual test checklist

Release build: `native/scripts/bundle-macos.sh` puts `winfer.app` and its `.dmg` into `native/target/bundle` (signed ad hoc,
unless `WINFER_SIGN_IDENTITY` is set). App data lives in `~/Library/Application Support/dev.winfer.native/`.

Tick what works; note anything that doesn't (what you did, what you expected, what happened).

## 1. Basics
- [ ] App opens; window has the sidebar, a `home` workspace and the browser panel.
- [ ] Sidebar folder button → "Add workspace" opens in winfer: browse or type a path, "Open as workspace" → a new workspace appears and is selected.
- [ ] Its "Clone repository" tab (or a git URL pasted in the Folder tab): pick the folder to clone into, Clone → the repo's workspace opens. A bad URL's error shows in the dialog; closing the dialog while it clones still adds the workspace, with a toast.
- [ ] ⌘B or the title bar's sidebar button: the sidebar slides out past the left edge as the content widens (180 ms), nothing stays behind; again brings it back with its width and scroll position. Toggling midway turns around without a jump. Hidden, the button has an amber dot while a thread needs you. Try it with a terminal and with the browser panel open.
- [ ] A chat with more than 25 messages: the lines at its left edge show 25 at a time and scroll with the wheel (the chat stays put); scrolling the chat keeps the current line in sight. In a narrow pane the text keeps clear of the lines.
- [ ] Right-click a workspace → Open, New <default agent> here, Reveal, Copy path, Remove workspace… (asks first).
- [ ] Right-click an agent in the sidebar → Focus, Zoom, Show in overview, Approve (when waiting), Interrupt, Restart agent, Change model…, Show changes / Open its review / Merge…, Reveal, Copy path/branch, Discard worktree…, Close; each works.
- [ ] Right-click a worktree in the sidebar → Open <any installed agent> here / Open a shell here, Reveal, Copy path/branch, Remove worktree….
- [ ] ⌘T opens Claude Code in that workspace (or a shell if Claude isn't installed).
- [ ] "New" menu lists providers; uninstalled ones are greyed out.
- [ ] Typing in a terminal works; colors, links (click) and copy/paste (⌘C/⌘V) work.
- [ ] Quit (⌘Q) and reopen: workspaces, panes and layout come back; Claude/Codex resume their last session.

## winfer code web UI performance
- [ ] Resume a session with hundreds of messages: only the latest 40 rows mount initially. **Show earlier messages** reveals 40 more without moving the message you were reading; repeat through the first page. No history is deleted.
- [ ] Cold long-history scroll: alternate very short and multi-screen messages, jump to the latest, then wheel/trackpad/PageUp through rows that have never been visible. With the backend idle, the scroll height must stay constant and scrolling upward must never jump downward. Repeat after loading an earlier page; then stream new output while paused near the bottom.
- [ ] Resize a populated code pane continuously, including height-only resizing. The latest message stays in view when following; scrolling up stops following, **Jump to latest** resumes it. Streaming while reading older messages does not pull you down; sending a new message does.
- [ ] While following a long running session, collapse expanded output as new output arrives and stream across several history-window trims (over 80 rows). The list must keep following without needing **Jump to latest**; wheel/trackpad, keyboard and scrollbar scrolling up must still pause it.
- [ ] Fenced code starts as plain text, highlights near the viewport after streaming finishes, and remains copyable. Test light/dark themes, `c++`, an unknown language, and a snippet over 50,000 characters (which stays plain). A blocked worker must not break the transcript.
- [ ] Close a streaming pane, switch workspaces, and reopen/resume a session: no late updates, duplicate output or accumulating timers/listeners. Clear/undo during streaming must not resurrect buffered text.
- [ ] Browser preview: `pnpm dev`, open `http://localhost:1420/?codeweb` in winfer's browser. Use a Performance recording with a long transcript; compare long tasks, DOM node count and resize frame times, not just navigation timing. Unit regressions: `pnpm test src/features/code`.

## 2. Tiling and keys (⌘/ shows all shortcuts)
- [ ] ⌘D / ⌘⇧D split right/down; ⌘W closes the focused pane (not the window).
- [ ] Drag a gap between panes to resize; ⌘⌃←→↑↓ resizes from the keyboard.
- [ ] ⌘⌥←→↑↓ moves focus; ⌘⇧⌥←→↑↓ swaps panes; ⌘1–9 focuses pane N.
- [ ] ⌘↩ zooms a pane and back; ⌘⌃L cycles layouts; ⌘⌃= equalizes.
- [ ] Drag a pane by its header onto another pane: edges place it beside (left/right/top/bottom), the middle swaps; Esc cancels.
- [ ] ⌘K palette: type "grid", Enter → grid layout.
- [ ] ⌘/ → click a shortcut → press new keys → it works right away and survives a restart; a taken chord offers "Use it here instead"; ↺ restores; ⌫ switches it off; "Reset all".
- [ ] Settings → New panes → Default agent (or the ★ in the New menu): ⌘T and "open a new window" start that agent.
- [ ] ⌘F searches a pane's scrollback (Enter / ⇧Enter to step).
- [ ] ⌘= / ⌘- / ⌘0 (Ctrl+Shift+= / - / 0 on Windows), ⌘/Ctrl + scroll or pinch over a terminal, or Settings → Terminals → Text size change every terminal's text; agents re-wrap to the new width; the size survives a restart. "Make the terminal text bigger" works in live voice.

- [ ] Drag the gap left of the browser panel to resize it (double-click resets); the width survives a restart.
- [ ] Sun/moon button next to the gear switches light/dark mode, terminals included; the choice survives a restart.

- [ ] Title bar tabs: "<workspace>" | "Overview" (⌘⇧O / Ctrl+Shift+Alt+O). Overview tiles every session of every workspace like a workspace (same headers, gutters, zoom, drag and drop, ⌘1–9), each labeled with its workspace; rearranging it doesn't touch the workspaces' own layouts.
- [ ] In the overview, click a session from another workspace and press ⌘T → the new agent opens in that workspace. The bar on top messages / approves / interrupts all, working or waiting agents across workspaces.
- [ ] Workspace view: the bar above the panes ("Message N agents in <workspace>") reaches all, working or waiting agents of that workspace only; Approve / Interrupt too. It's hidden in workspaces without agents.
- [ ] Windows: the sidebar toggle sits at the left edge of the title bar (no gap for macOS window buttons).

## 3. Agents, status and worktrees
- [ ] An agent opened in a git repo shows a branch badge (`claude-1`); its terminal starts with a "worktree …" line.
- [ ] Send Claude a prompt: its status dot turns green (working), then blue (done) when it stops.
- [ ] While you're in another app, an agent finishing or asking permission shows a macOS notification.
- [ ] While you're in another app, Claude asking for permission shows a notification with its actual question (e.g. "Bash command · rm -rf dist · Do you want to proceed?") and Approve / Decline; each answers in the pane without switching to winfer. An open question gets a reply field (macOS) whose text is sent to the agent; clicking the notification opens that session. macOS: set winfer's notification style to "Alerts" (System Settings › Notifications) to keep the buttons on screen; with "Banners" they appear on hover.
- [ ] Ask a WinferCode thread to "investigate A and B in parallel threads and compare them": it ends its turn, and each thread's final reply arrives in its chat by itself, without you writing anything. Ask for two unrelated jobs in separate threads: it isn't woken when they finish.
- [ ] ⌘J jumps to the agent that needs you.
- [ ] Sidebar agent rows show a thin progress bar under the name (with the percent on the right).
- [ ] Worktree rows show how old they are (last commit, else folder), "N ahead", "uncommitted", or "✓ merged" when nothing on them is missing from the base (safe to remove); merged ones are listed last; hover for details.
- [ ] Sidebar → "Branches" starts with the project folder itself (badge "project", its branch, age, uncommitted): clicking it opens an agent directly in the project folder (no worktree).
- [ ] "+" next to "Branches" (or right-click a workspace/branch → New worktree from a branch…, or the palette): search local and remote branches (Fetch updates them), pick one or start a new branch from it, then "Open <agent> in a worktree" or "New workspace from it" (a workspace rooted in that worktree, worktrees off). Branches checked out elsewhere say where.
- [ ] Sidebar → "Worktrees" under the active workspace lists the repo's worktrees no pane uses (closed agents' and hand-made ones, e.g. `git worktree add ../x -b x`); clicking one (or ▶) opens the default agent inside it with diff/merge/review working; 🗑 removes it (winfer's own branches are deleted too, others kept). New worktrees show up within 20 s or when winfer gets focus.
- [ ] Click the branch badge: diff view shows the agent's changes; Merge works once the agent committed; Discard removes the worktree.
- [ ] ⌘. interrupts the focused agent.

## 4. Orchestration
- [ ] ⌘⇧I broadcast: message goes to the selected agents.
- [ ] ⌘⇧R race: enter a task, pick 2+ agents, Start → each runs in its own worktree; the board shows their changes; Pick merges the winner and removes the others.
- [ ] Ask Claude: "use the winfer tools to list the panes" → it calls `list_panes` (it will ask permission). Try "start a codex agent and tell it to …".
- [ ] Recipes: ⌘K → "Recipe: Full stack" sets up agents + layout + localhost:3000; "Recipes…" → save the current layout under a name.
- [ ] Sidebar "Latest" shows what happened.
- [ ] Review inbox (sidebar "Review", ⌘E): when an agent finishes work in its worktree, a card appears with a summary, changed files, "Run tests" and (if it started a dev server) a screenshot. Merge commits leftovers and merges; then "Close agent and delete worktree". Send back types your comment into the agent. Race cards show "Pick".
- [ ] Conflict preview: two agents edit the same line in their worktrees and finish → both cards say "Conflicts with <other agent> in <file>" (red); same file, different lines → "<other> also edits <file>" (amber). After merging one, the other says "Conflicts with main in <file>"; a branch whose base moved without conflicts says "main moved N commits ahead · merges cleanly". Agents still working count too.
- [ ] Merge queue: "Queue" on a card (or "Merge all (N)" in the header with 2+ open cards, oldest first) → the queue panel shows each branch: Syncing (brings in the base's new commits), Testing (the project's tests, when "Test before each merge" is on and the branch isn't already tested and up to date), Merging, Merged. No dialogs; uncommitted changes are committed. A conflicting branch stops as "Conflict" with the files, and "Ask agent to resolve" types instructions into its pane and takes the card off; failing tests stop as "Stopped". Either way the next branch goes on. ↺ retries, × takes one out; "Clear finished".
- [ ] Cost per task: cards of agents in a worktree show what they spent so far (coin icon, "$1.23 · 2.1M"; tooltip per model). Merged entries in History show the cost too.
- [ ] History (sidebar, ⌘⇧H): every merge (review card, pane menu, voice, race winner) appears with title, summary, task, files, branch → base, +/− lines, tests and the merge commit (copy). Search matches all words in titles, summaries, tasks, branches and file names; switch between this workspace and all; entries survive restarts.
- [ ] Say "what's done?" → the inbox opens and the summaries are read aloud.
- [ ] Sidebar and pane headers show what each agent works on (Claude Code's terminal title, else the task), with its CLI's icon; hover shows the CLI name.
- [ ] Start OpenCode/Codex without a task: no progress bar or percent. Give a task: estimates appear; while it works the bar stays below 100; when it stops after finishing, it can reach 100.
- [ ] Give an agent a task: a thin bar under its pane header and a percent fill in within about a minute and only move forward; the sidebar shows "N working · X%"; Sessions (⌘O) lists every agent with task, bar and current step. Finishing jumps to 100%; a new task starts at 0%.
- [ ] Say "how far are the agents?" → the overview opens and progress is read aloud.

- [ ] In the Overview tab, Review shows cards from every workspace (with the workspace name), its sidebar count covers all workspaces, and History opens on "All workspaces"; in a workspace both stick to that workspace.

## 5. Browser
- [ ] Address bar: `github.com` loads; clicking, scrolling and typing in the page work; back/forward/reload.
- [ ] The browser's ⋯ menu: bookmarks, console (errors are counted on the ⋯ button), mobile view, invalid certificates. It shows over the page; Escape and a click beside it close it. In mobile view a phone icon in the toolbar goes back.
- [ ] Downloads button: a ring fills while a file downloads, with a badge from two on; it spins when the size isn't known. A dot stays when one finished (red: failed) until the popover was opened. In the popover: cancel, try again, show in folder, Clear, Open Downloads folder; Escape and a click beside it close it. Ended ones are there after a restart. On a paired machine's browser the rows say "Saved on <machine>" and have no folder buttons.
- [ ] Run a dev server in a terminal (e.g. `npm run dev`): a `localhost:5173` chip appears in the pane header; clicking it opens the preview.
- [ ] Crosshair (⌘⇧C): hover highlights elements; click → element details are pasted into the agent's prompt (not sent).
- [ ] Console icon shows a red count when the page logs errors; "Send errors to agent" pastes them.
- [ ] Ask Claude to open a page with its browser (Playwright MCP): the tab appears with an **agent** badge.
- [ ] Native: while an agent uses the shown tab, the page's edge glows and a pill at its bottom names the step ("Clicking", "Typing", "Scrolling", "Taking a screenshot"…); its cursor glides to what it clicks, which gets an outline and a ripple. The page doesn't move or change size, clicks go through, and it all fades a few seconds after the last step. The outline goes with its element: when the page is left, or the click takes the element away.
- [ ] Start a thread with "No project" whose agent opens a page: its tab comes to the front of the panel beside the project's tabs, also when no project is open at all.
- [ ] macOS app bundle, pages as native views: scrolling has momentum, the cursor changes over links and text, right-click shows the page's menu, a `<select>` opens macOS's own list, and typing with an input method (Japanese, dead keys) works.
- [ ] ⌘F, ⌘+, ⌘0, ⌘T, ⌘W and ⌘L work with the keyboard in the page; the command palette, menus and tooltips show over it.
- [ ] A page's `confirm()` shows winfer's dialog; Enter and Escape answer it. "Choose File" opens macOS's picker.
- [ ] Browser bookmarks: the star in the address field (or ⌘D / Ctrl+D) saves the page; ⋯ → Bookmarks lists them; pinning one there puts it in a bar under the toolbar. Click opens it in the tab, ⌘/Ctrl-click or middle click in a new one. All of it is still there after a restart.
- [ ] Right-click a browser tab → Pin tab: it goes to the far left of the strip, before every workspace's tabs, as its icon only (title on hover, and its workspace's name when several workspaces show), without a close button; middle click doesn't close it and an agent opening a page of the same site doesn't take it over. ⌘1 / Ctrl+1 is the first pinned one. Unpin puts it back in its place. After a restart the pinned ones open again with the workspace's browser, on the page they showed last; ones that were unpinned or closed don't.
- [ ] Undock the browser, resize it, dock it again: the page keeps its state. While the window is covered, an agent can still click and take screenshots.
- [ ] Log in to a site, quit with ⌘Q, start again: still logged in. Activity Monitor shows no `winfer-browser-helper` left after quitting.
- [ ] macOS app bundle: sign in to a Google account. If it asks for a passkey, Chromium's "Passkeys" window offers a QR code for the phone (macOS asks once for Bluetooth) and Cancel goes back to the page; quitting with that window open leaves no crash report.
- [ ] Android tab (next to Browser): with no adb installed it says how to get it; with a phone attached (USB debugging on, authorized) or an emulator running, it appears in the list and its screen mirrors live.
- [ ] Click taps, drag swipes, scroll wheel scrolls, typing goes to the focused field; Back / Home / Recents / Power buttons work; Reconnect restarts the stream.
- [ ] An emulator that isn't running shows a Start button that boots it.

- [ ] Terminal tab (or Ctrl+`): a shell in the workspace folder; it keeps running when switching tabs or workspaces (each workspace has its own); the ↻ button restarts it. Ctrl+` again hides the panel.

- [ ] Viewer tab: in Claude Code, Codex, OpenCode and a shell (`ls *.md`), hovering a file path the agent printed (`Read(docs/PLAN.md)`, `Edited src/x.rs`, `README.md:12`, `~/notes/a.md`, absolute paths) underlines it; click opens it in the Viewer tab (markdown rendered, images shown, other files with line numbers, scrolled to the `:line`); ⌘-click (Ctrl-click) opens it in the code editor. Paths that don't exist aren't links. Paths in a worktree pane resolve inside its worktree.
- [ ] OSC 8 links to files (`printf '\e]8;;file://%s/README.md\e\\README\e]8;;\e\\\n' "$PWD"`, Codex's `vscode://file/…` citations) open in the Viewer too; web links still open in the default browser.
- [ ] Questions: in a Codex pane, "use ask_user to ask me which color I like (Red, Blue)" → a winfer dialog shows it (pane goes needs-input, phone gets it with Red / Blue / Type something); answering on either side returns it to Codex, Esc/Dismiss tells it you declined. In winfer code on Codex or ChatGPT, the same prompt shows the TUI picker instead (also answerable from the phone). Claude Code panes don't get `ask_user` (they have AskUserQuestion).
- [ ] Codex, outside plan mode: give it a task blocked on a manual action (e.g. reconnecting a USB device) without naming `ask_user` → it opens the question picker with completion/defer options and waits, rather than asking in chat or polling a background task for the reply. Answer and confirm it continues; repeat in a resumed thread.
- [ ] In a rendered document: links to other files open them in a new viewer tab (`#heading` and `file.md#heading` scroll), web links open in winfer's browser, relative images and README-style HTML (`<p align="center"><img …>`) show; `<>` shows the source. Editing the file (e.g. by an agent) updates the view within ~2 s, keeping the scroll position.
- [ ] Viewer toolbar: copy path, show in Finder/Explorer, open in editor; "+" opens files from a dialog; middle-click closes a tab; open tabs survive a restart.
- [ ] Viewer PDFs: open a multi-page `.pdf` (also `.PDF`) from a terminal link or the file picker. Pages render locally, including offline; Previous/Next stop at the first/last page. Reload reads changes from disk; switching/closing tabs while loading or zooming causes no errors. Missing, oversized, corrupt and password-protected PDFs show an error, never a text editor.
- [ ] Viewer pictures, PDFs and videos: at 100% all of it shows, centered, in tall, wide, narrow and very short panels, for portrait and landscape files; small pictures are enlarged. Dragging the side panel's edge or resizing the window refits it as it moves; a PDF page turns sharp again shortly after, without a flash. Zoomed in (buttons, pinch, Ctrl/⌘ + scroll, double click; a mouse wheel zooms pictures and scrolls PDFs) every edge can be reached by scrolling or dragging, and a click on the percentage goes back to 100%.
- [ ] Ask an agent to "show me PLAN.md in winfer" → it calls `open_file` and the Viewer shows it.
- [ ] Viewer editing: pencil → the file becomes a text area; ⌘S / Save writes it, Cancel (or Esc when unchanged) leaves. If an agent changes the file meanwhile a banner offers "Load theirs"; saving then asks to Overwrite.
- [ ] Viewer comments: hovering a block of a rendered markdown file shows a comment icon left of it; the comment box at the bottom saves `<!-- @user: … -->` into the file after that block, shown as a note (× deletes it). Agent replies (`<!-- @agent: … -->`) show as notes with a ✓ to resolve. The send button (with the comment count) asks a chosen pane's agent to address them; the agent finds them by reading the file.

- [ ] OpenCode 2.x pane (status plugin): while you're in another app, it asking permission (e.g. a `bash` command with `"permission": {"bash": "ask"}`) or asking a question (question tool) shows a notification, and finishing a turn shows "OpenCode finished" (subagents finishing don't). Status dot follows working / waiting / done. OpenCode 1.x keeps the output-quiet heuristic.
- [ ] OpenCode pane: ask it to open a page and click something / take a screenshot (tools `winfer-browser_*`), and to "notify me when you're done" (`winfer_notify_user`); a native notification appears. Works with OpenCode 1.x and 2.x (2.x is started with `--standalone`).

## 6. Voice (live)
- [ ] Settings → Voice → Live voice: paste an OpenAI API key (account with credits) → Save → "Stored in the keychain". Without a key and only a ChatGPT sign-in, starting live voice says a key is needed.
- [ ] Settings → Voice → Microphone lists your devices after the first Test (macOS asks for microphone access once); Test → "Heard you on …" with a moving meter.
- [ ] ⌘⌥V (or the wave button in the title bar) → the panel shows Connecting…, then the model greets you aloud; the meter moves when you talk.
- [ ] "Open two Claude panes and have one write tests for the login" → two panes, one with that prompt; "what is pane 1 doing?" → a spoken summary of its output.
- [ ] "Tell Codex to also update the changelog" → sent to the Codex pane. "Close all panes" → it asks first and only closes after "yes".
- [ ] "Open localhost 5173 and click Settings" → the browser panel opens it; the model loads the browser tools once, then clicks.
- [ ] Let an agent finish while live → the model mentions it. Interrupt it mid-sentence by talking; mute and hang up from the panel; "bye" ends the conversation.
- [ ] ChatGPT plan: with Codex logged in (`codex login`) and no API key (or Connection → ChatGPT plan), ⌘⌥V → "Uses: ChatGPT plan (Codex login)", the voice answers; "open a Claude pane and tell it to write a README" → a short pause, then the pane opens with that prompt and the voice confirms; "close all panes" → it asks first. Without a Codex login it says to run `codex login`.
- [ ] Settings → Voice → System prompt: change it (e.g. "Answer in German") during a conversation → the next answer follows it; Reset to default.
- [ ] Optional: enable "Speak agent updates aloud" and let an agent finish while you're elsewhere.
- [ ] Settings → AI → "Continue with ChatGPT" → the browser asks you to sign in, name the agent and allow winfer to use your plan → back in winfer: "Signed in as you@…". Test connection shows a latency. The LLM model picker lists your account's models (gpt-6-luna, gpt-6-sol, …). Sign out → the LLM falls back to the Codex CLI (or Claude Code); signing in again skips the naming step. Declining in the browser → "You declined the sign-in."
- [ ] Restart winfer → still signed in. After an hour of use the token renews silently (no sign-in prompt).
- [ ] LLM (Settings → AI): ChatGPT once signed in; without a sign-in it's the Codex CLI with its own login, then Claude Code (an option is greyed out until it's available). Pick another ChatGPT model, then switch to Codex (type a model or leave it empty) and to Claude Code (type a model like "haiku") and repeat. Off → progress estimates and review summaries are off.

## 6a. Usage limits
- [ ] After a Claude Code pane in winfer answers once, a ring with the Claude icon appears in the title bar; your own Claude status line still shows in the pane.
- [ ] After a Codex turn, a Codex ring appears (read from ~/.codex/sessions). Rings drain with use: green, amber under 30% left, red under 10%.
- [ ] Click the rings: 5-hour and weekly bars per agent, reset times, "at this pace runs out …" once there's ≥15 min of history; OpenCode shows today's tokens and cost.
- [ ] The New menu shows "% left" next to Claude Code / Codex; pane headers show only the context bar, not the usage limits.
- [ ] Crossing 80% / 95% used shows a toast (native notification when winfer is in the background); at 100% the toast offers "Continue in Codex" (or the agent with most room), which opens it next to the pane in the same worktree with the task and last output.

- [ ] Context: Claude Code, Codex and OpenCode pane headers show a small bar with how full the context window is (number hidden in narrow panes; tooltip "84k of 200k tokens"); amber from 60%, red from 85%. Claude updates with its status line, Codex after each turn (and every 30 s while working), OpenCode 2.x every 20 s (from its session database).
- [ ] Settings → Usage history: "By task" lists each checkout (project folder or worktree) the agents worked in during the range, most expensive first, named after the session working there (or the project/worktree name), with agent colors, last activity, tokens and cost; agents working in a subfolder count toward its checkout. The first launch after updating reads all logs again (a few seconds).

## 6b. Feedback and motion
- [ ] Dialogs (Settings, palette, review, history…) fade in; menus pop in; new panes grow in; switching workspace or Overview fades the content.
- [ ] A new agent pane shows "Creating worktree…" then "Starting Claude Code…" until its first output.
- [ ] Merge / discard / remove worktree show a toast with a spinner, then "Merged …" / "Removed …" (bottom right). Copy path / branch / commit SHA shows "Copied".
- [ ] Waiting-for-input dots pulse a ring; a sidebar row flashes when its agent finishes; progress bars sweep while estimating.
- [ ] Spinners on: diff loading and refresh, sessions refresh, settings Save / Test connection, "Starting browser…", worktree being removed; history shows placeholder cards while searching; review cards show a placeholder summary.
- [ ] macOS "Reduce motion" turns the animations off (spinners keep turning).

## 6c. Winfer Connect (native)
Two instances on one Mac: `WINFER_NATIVE_IDENTIFIER=dev.winfer.native.connect-a WINFER_VAULT_FILE=/tmp/a.json` and the
same with `-b`. Until the relay with peer rooms is deployed, run `npx wrangler dev --port 8799` in `relay/` and set
Settings → Connect → Relay URL to `http://127.0.0.1:8799` on both. `WINFER_CONNECT_TRACE=1` prints the link's steps.
- [ ] Settings → Connect shows the other instance under "On this network"; Pair → both show the same code; "Codes match"
  on both → each lists the other under Paired machines with "LAN · n ms".
- [ ] Create pair link on A, paste into "Got a link?" on B → same code on both → paired; "They don't match" cancels on both.
- [ ] Settings → Connect lists This machine, the paired ones (link, session count) and those nearby; a paired one shows
  its CPU (with a sparkline), memory, disk and battery (laptops) or uptime, its round trip over the last minutes, its
  sessions (click opens one), its link and what's on it, and Notifications / Sync memory / Unpair. This machine shows
  its own numbers and settings. "Pair a machine or server" shows the three ways in; a pairing shows its steps and the
  code in digits. A winferd from before `machine.get` still shows its load and memory (from its mirror).
- [ ] Settings → Updates → Winfer Connect says how the paired machines stand; "Show updates" there, the update toast and the
  update button at the bottom left of the sidebar all open the updates dialog: this machine's update with "Install and
  restart" and its notes, and the paired machines. Esc closes only the dialog, also over Settings. The sidebar button also
  shows while only a paired machine has something newer.
- [ ] The updates dialog's Stable | Nebula switch is the release channel of Settings → Updates: switching checks again, and
  paired desktops and winferd offer and install the newest of that channel (`winferd update --channel nebula` on a server).
- [ ] An agent CLI that no longer starts (delete a file of Cursor's install) is offered as outdated; "Update" reinstalls it.
- [ ] The updates dialog lists each paired machine's winfer (or winferd) and agent CLIs with what's newer; "Update"
  on one, a click on an agent's chip, or "Update all" (footer, next to "Later") updates them: agents one after the other, winfer last. The machine
  restarts and comes back with the new version; a failure shows on its row with "Try again". With agents working or waiting
  there it asks first. Settings → Connect and the machine's menu offer the same for one machine. A winferd from before
  `updates.get` only offers winferd; an older desktop says it has to be updated there once. Development builds refuse
  updating their winfer; `WINFERD_UPDATE_BASE` points a test winferd at a made-up release.
- [ ] A remote workspace in the sidebar names its machine with a chip; hovering it shows the machine's card (link,
  CPU/memory/disk, sessions, agents, New thread / Terminal / Browser / Files, Details →). Filtered to one machine, the
  strip shows its CPU, memory and disk; its menu has New thread first and Notifications / Machine details last.
- [ ] Quit B: after ~10 s A toasts "… went offline"; start B again: "… is back". A blip of a few seconds says nothing.
- [ ] The sidebar's Connected section lists the other machine's workspaces and sessions with live status; "+" starts a
  session there; right-click → Interrupt / Close on that machine.
- [ ] Click a remote shell: it opens as a tile "… · <machine>"; typing works; the other machine's tile says "Viewed on
  <name> · Take back"; Take back → this tile says "Sized by <name> · Fit here"; typing takes the size back.
- [ ] Click a remote WinferCode chat: the chat UI shows its transcript; sending a message runs it on the other machine.
- [ ] Have an agent on the other machine start a watcher and a background shell, then open the background chip on its tile
  here and expand each row: the output appears and keeps updating, and "Open log" shows the whole log.
- [ ] Quit and reopen: remote tiles come back and re-attach. Quit the other machine: tiles say "offline · reconnecting…".
- [ ] A remote agent finishing while you're away from it: native notification "<title> · finished on <machine>"; none
  while you were active on that machine in the last 2 minutes.
- [ ] An agent here calls `list_machines`, `list_remote_panes`, `send_to_pane` with `"<machine>:1"`, `read_pane`, and
  `spawn_remote_agent`.
- [ ] Workspaces from agents, on a desktop and on a server alike: `add_workspace` (folder, clone), `remove_workspace`
  (refused for its own), `new_remote_workspace`/`remove_remote_workspace` on the other kind of machine; folders stay.
- [ ] An agent here: `new_remote_workspace` on a server, `spawn_remote_agent` there (its answer names `machine:N`),
  `remote_pane_action` approve, `list_reviews`, `review_action` merge; `machine_usage`; `pair_machine` link → the server
  command pairs a new server with no click; `push_sign_in` (test account only).
- [ ] An agent on a server: `list_machines`, `spawn_remote_agent` on the desktop, `send_to_pane`/`remote_pane_action` on
  `"<desktop>:<n>"`, `list_reviews`/`review_action` for the server's own reviews.
- [ ] Machine A paired with B and C, B not with C: an agent on B calls `link_machine` for C (`list_machines` there names it
  under "Could be linked"). A asks in a dialog, and notifies when it's in the background. "Link machines" → B's agent goes
  on and reaches C; "Don't link", × or Esc → it's told no, and asking again within 10 minutes doesn't show the dialog. Quit C
  while A asks, then agree: it failed, and "Try again" works once C is back. C a desktop: it asks there, too. B a desktop:
  both A and B ask, and one answer closes both.
- [ ] Close a thread of another machine that runs in a worktree (a desktop's and a server's): the dialog names the folder,
  branch and machine; "Close and remove worktree" deletes both there, "keep worktree" leaves them. A pane's "Close on that
  machine" offers the same; a machine on an older winfer offers only the plain close.
- [ ] Browser tabs of the other desktop: open a page in its browser panel; here right-click the machine (or its
  workspace) → "Show its browser" → the panel shows that tab with the machine's icon on its favicon ("‹machine› · ‹workspace›" on hover); Overview lists its tabs too.
  Click, type, go back, open and close a tab. The page fills this panel and lays out again as you resize it; the other
  machine's own panel shows it fitted meanwhile, and clicks and typing work there too, also with the page zoomed or that
  window covered. Switch to another tab here, close the panel or quit: it has its own size (and zoom) there again at once.
  Double-click a handle at the page's edge there: it has its size back, until you resize the panel here. An agent there
  resizing the page: both show the new size, and its clicks land where they should. Quit the other: its tabs leave.
  With a remote tab in front, click a link in a chat or terminal of this machine: it opens here. Click one in a tile (or
  the PR number or dev server link) of a remote thread: it opens in that machine's browser, whichever tab was in front.
  Watch the same tab from two more machines, one at a smaller window or on the relay: the one that was resized last has
  its size, the other shows the page fitted until you resize it; nothing flickers or jumps between sizes once you stop.
  Quit the one that has it: the other's size comes back. With one of the machines on an older winfer it still works, but
  a page on that one keeps its size.
  `CHROME=…/chrome-headless-shell cargo test -p winfer-core --test browser_watched -- --ignored` checks whose size it has.
  Dev aid: `WINFER_NATIVE_CONNECT_BROWSER=1`, and `WINFER_NATIVE_LAYER=browser` on the other.
- [ ] Unpair on one side: the other side drops the pairing too.
- [ ] Encryption: `winferd`'s `control/status.json` says `"postQuantum": true` for a machine on this version, `false`
  for one from before it, and both work. `cargo test -p winfer-connect -- --ignored relay_tls` checks the relay's TLS.

## 6d. winferd (servers)
Build with `cargo build -p winferd` (Linux: in Docker, `rust:1-bookworm`; it links only libc). A throwaway copy:
`WINFER_NATIVE_IDENTIFIER=dev.winfer.server.test winferd run`.
- [ ] Settings → Connect → Create pair link; on the server `winferd pair '<link>'` (daemon running or not) prints the
  code and "Paired with …"; the desktop lists the server (server icon) under Connected.
- [ ] "+" on the server's row starts a shell/agent there; clicking it opens a tile; typing works.
- [ ] Restart winferd: the tile re-attaches (a new shell); the server's panes are still listed.
- [ ] An agent on the desktop: `spawn_remote_agent` on the server, `send_to_pane "<server>:1"`, `read_pane` shows its output.
- [ ] `winferd status` lists the desktop as online; `winferd unpair <name>` removes it on both sides.
- [ ] `install.sh --pair '<link>' --name <name>` on a fresh Linux box with systemd: installs to `~/.local/bin`, starts the
  user service, prints the code; the desktop shows `<name>`. Without systemd it says how to start it.
- [ ] With a newer release out: the server's row shows "Update"; clicking it updates and restarts winferd (tiles
  re-attach); `winferd update --check` / `winferd update` do the same from the server.
- [ ] `docker build -f native/crates/winferd/Dockerfile -t winferd .` then `docker run -d -v winferd:/data -e
  WINFERD_PAIR='<link>' -e WINFERD_AGENTS=claude winferd`: pairs (code in `docker logs`), `claude` runs in a tile.
- [ ] WinferOS (its own repo, RickyDane/WinferOS): `/os` in a chat explains itself; `/os install box` shows each step in a
  toast, ends with a notice in the chat, and `box` is under Settings → WinferConnect with no code to confirm. Again: updates
  it, doesn't pair again. The palette's entry asks first. An agent's `install_winfer_os` returns at once and it's told in its
  chat when the machine is ready. `/os install user@server` on a Debian 13 server. With `WINFER_OS_INSTALLER=<path to
  install.sh>` winfer uses that one instead of the released one.
- [ ] A worktree made on a WinferOS machine has the project's `node_modules` and build folders from the start.

- [ ] Server row "+" → "New workspace (folder or git clone)…": folders list with ".." and git marks; "Open as workspace"
  adds it (in the "+" menu); a git URL + Enter clones it there. The row's tooltip shows winferd's version and health.
- [ ] Settings → Accounts → push icon on a signed-in Codex/Claude account → "Push to ‹server›": toast "Signed in on …";
  an agent of that kind on the server starts signed in; the icon turns accent. A refresh on either side reaches the
  other within ~30 s (compare `auth.json` / `.credentials.json`).
- [ ] Review on a server: start an agent in a worktree on the server and let it change something. When it finishes,
  Review lists it under the server's name with a summary (`WINFERD_REVIEW_SUMMARY=off` turns that off) and the sidebar
  shows "1 task to review" under the server. Run tests, Send back (the text reaches the agent there), Queue with "Run
  tests first" → the queue shows Syncing/Testing/Merging/Merged and the base branch on the server has the merge;
  Discard deletes the worktree and branch there. Dev aids: `WINFER_NATIVE_CONNECT_SPAWN='~/repo|claude|task'`,
  `WINFER_NATIVE_CONNECT_REVIEW=open|merge`.
- [ ] Usage on a server: Settings → Usage → machine picker → the server: Limits and Spend show its sign-ins' numbers
  (refreshes every 30 s while shown). Dev aid: `WINFER_NATIVE_CONNECT_USAGE=limits|spend`.
- [ ] Phone on a server: `winferd mobile pair` (or Settings → Mobile → Your servers → Pair a phone) → scan → the PWA
  lists the server's agents, starts one, answers it; with the desktop closed an agent finishing there pushes to the
  phone. `winferd mobile list` / `revoke <name>`; the phone stays paired across a daemon restart.

- [ ] Chat on a server: start a winfer code chat on the server with a first message → it runs there; approve its tool
  call from the desktop (sidebar "Needs you → Approve") and from a phone paired with the server (Allow/Deny show the
  exact command); the phone's thread shows the conversation in order; restart winferd → the thread is still there.
  Dev aids: `WINFER_NATIVE_CONNECT_SPAWN='~/repo|winfer@local/<model>|task'`, `WINFER_NATIVE_CONNECT_APPROVE=1`.
- [ ] Server follow-ups: Review → Changes on a server review shows its diff; History → the server's chip lists its
  merges; Settings → Mobile → Your servers lists a phone paired with it and Unpair removes it there; a phone's thread
  of a server's Claude Code shows its conversation; the server row's menu → "Show its browser"; a cloned workspace
  with no sessions shows "New session" under the server; `winferd deploy-key` prints a key and the clone dialog's
  "Copy deploy key" copies it (shown for `git@`/`ssh://` URLs). Dev aids: `WINFER_NATIVE_CONNECT_REVIEW=changes`,
  `WINFER_NATIVE_CONNECT_HISTORY=1`, `WINFER_NATIVE_CONNECT_UNPAIR=1`, `WINFER_NATIVE_CONNECT_BROWSER=1`.
- [ ] New thread dialog: projects on the left under their machine, the picked one's options on the right; the arrows reach
  the headings too (Enter opens that machine's add dialog); under 900 px wide the columns stack.
- [ ] The machine headings' "Open or clone" there, and "Open or clone project…" in the welcome screen's project menu: a folder
  or git URL added there is selected at once (search cleared, keyboard back in the list) and the thread starts in it,
  also when that machine has another project of the same name. Esc closes only the folder dialog.
- [ ] Browser on a server: open a tile of a server agent, have it use its browser tools (or open a page through
  `$WINFER_CDP_URL`) → the browser panel shows the server's tab after the workspace's own (a server icon on its favicon, its name on hover);
  click and type in it, go back/forward, open and close a tab; stop the server → its tabs leave the panel. Restart
  the app with a server tile open → the tile still shows the server's pane (it must never start a local agent).
  Dev aid: `WINFER_NATIVE_BROWSER_INPUT_FILE=/tmp/x` (`click x y` / `type text` lines).

## 7. Windows
- [ ] Installed CLIs (Claude Code, Codex via npm, …) show as installed in the "New" menu and start in a pane.
- [ ] Shortcuts use Ctrl+Shift (Ctrl+Shift+T new pane, Ctrl+Shift+K palette, Ctrl+Shift+/ shortcuts); tooltips and the empty screen show the same keys.
- [ ] Hold Alt+Space to talk; if another app owns it, Settings says so and the mic button still works.
- [ ] Native: the title bar shows minimize, maximize/restore and close at the right edge (close turns red on hover); dragging an empty part of the title bar moves the window, double-clicking it maximizes, and dragging to a screen edge snaps.
- [ ] Native browser panel (WebView2): the page sits in the panel with rounded corners; at 100%, 150% and 250% scaling (also switched while running) it's sharp and in place, and clicks land where they should.
- [ ] Over the page, the palette (Ctrl+Shift+K) with its dimming, the New menu and the toolbar's tooltips draw over it (over a still of the page, as sharp and in place); closed with Esc and without moving the mouse, an animated page moves again at once (typing, scrolling). Meanwhile an agent's screenshots are live.
- [ ] Clicks, typing, the wheel and dragging reach the page; a press that starts on the page and ends outside keeps the drag; one that starts outside and moves over the page isn't the page's; the mouse cursor follows the page (text beam, hand).
- [ ] An agent uses the shown tab: glow, pill, cursor and outline show over the live page as on macOS (they're a window of their own that lies over it). Clicks, the wheel and typing still reach the page; they follow the page when the window or the panel is moved, resized, minimized, scaled or undocked, stay under another app's window in front, and show under a menu or dialog over the page. Quitting meanwhile closes winfer at once.
- [ ] Toasts (bottom right) over the page: they stay on top of it, the page stays live, and they don't blink when the palette, a menu or a tooltip opens or closes. Hovering fans them out, their buttons and × work and the page under them gets no click or hover; a click beside them is the page's. With an agent in the shown tab, they're above its glow and pill. They stay in place when the side panel is closed or opened and the window is moved, resized or minimized.
- [ ] With several browser tabs open (some by agents), one of them shown: minimize every window → the desktop's icons can be clicked everywhere, also at the top left and where the page was. Restore and move winfer: the page is in place, and a `<select>`'s options and the right-click menu open where they belong.
- [ ] Undock the browser and close its window with Alt+F4, five times: winfer's memory in Task Manager stays where it was after the first.
- [ ] Undock the browser, move and maximize its window (page follows, right-click menu at the mouse), then close it with its close button or dock it with the toolbar button: the page comes back with what was typed into it.
- [ ] The page never blinks: undocked, on a page that stays as it is, while an agent works in the main window and that is minimized, restored and clicked a few dozen times (the page went dark for a moment every now and then); docked, while the sidebar, the side panel or the tiles are resized (it stays live, an animation in it goes on). With a menu or the palette over it, close the panel or switch its tab, then open it again: nothing of the page from before shows.
- [ ] Right-click: the page's menu opens at the mouse, with Back/Forward/Reload/Copy/Select all/Inspect element; Inspect element opens DevTools in a window of its own (no extra tab in the panel).
- [ ] With the page focused, Ctrl+L, Ctrl+F, Ctrl+T, Ctrl+W, Ctrl+= / - / 0 do winfer's thing; Ctrl+A/C/V and typing stay with the page; AltGr characters (e.g. @ on a German keyboard) type into the page.
- [ ] Find (Ctrl+F): typing goes into the find bar and the count reads "1 / 3" etc.; alt-tab away and back with the find bar focused → typing still goes there; with the page focused → still the page.
- [ ] A link with target=_blank opens a new tab; an agent (Playwright over the CDP endpoint) sees it as a page.
- [ ] alert/confirm/prompt show winfer's dialog; downloads land in Downloads with a "Saved … to Downloads" bar.
- [ ] Quitting with DevTools open closes winfer at once and leaves no msedgewebview2 of its own running.
- [ ] Native: with no WebView2 runtime, the panel uses a Chrome/Edge stream; with no Chrome/Edge either, or one that fails to start, it shows the error and a Retry button (it doesn't flicker tabs open and closed).

## Known gaps
- Unsigned build; no auto-update yet.
- Windows: status hooks are unlikely to work yet.
- Windows browser panel: an agent's `browser.newPage()` in the default context fails ("browserContextId is missing"), as on macOS; agents use contexts of their own.
- Browser tabs aren't restored after restart (pinned ones are); IME/composed input in the browser isn't supported.
- No undo for voice actions.

## Plugins
- [ ] Settings → Plugins: the search box filters Installed and the store; clicking a tag searches it. The store lists Secrets and Example: hello (needs network; "Retry" if it fails).
- [ ] Install Example: hello → asks first → it's under Installed, on: "Run tests", "Run lint", "Count agents by status" and "Recipe: Agent + tests" appear in ⌘K and work; Gemini CLI appears in the New menu (greyed out if not installed). Say "run the linter" → runs the plugin tool.
- [ ] Turn it off → its palette entries, agent and recipe are gone. Uninstall → it's back in the store.
- [ ] Copy a folder with a broken plugin.json into the plugins folder → Reload → it shows the error, marked "local".
- [ ] A plugin page with a text field (winfer bench → New run → a contender's model): arrows, ⌥+arrows, Backspace and fn+Delete move and delete as in any field and type no boxes, ⌘A/⌘C/⌘V work, ⌘K still opens the palette. The cursor is a hand over buttons, a text cursor over fields, and winfer's own beside the page. The same in an HTML file in the viewer.

## Secrets plugin
- [ ] Install Secrets → a "Secrets" tab appears in the title bar (and "Secrets: manage stored secrets" in ⌘K).
- [ ] Add API_TOKEN (any value), a login with a username, and an env var with "Ask before agents use it" off. Pointing at a row shows Show / Hide and Copy; clicking it opens the editor (empty value keeps it), which also has Delete. Only the one that doesn't ask has a badge; from six secrets on there's a search and a filter by kind; the values are in Keychain Access under `dev.winfer.app.plugin.secrets`, not in `plugin-data/secrets/vault.json`.
- [ ] Ask Claude Code "list my secrets": it calls list_secrets and sees names, descriptions and the username, no values.
- [ ] Ask it to run `echo $API_TOKEN | tee out.txt`: winfer asks first (shows the command); the reply says `[secret API_TOKEN]`. Decline → the agent is told the user declined. The env var without approval runs without asking.
- [ ] Open a login page in the browser panel and ask the agent to fill the password field with the login's secret: it's typed in without the agent seeing it.
- [ ] Turn the plugin off → the tab and the agent tools are gone (new agents don't list them).
- [ ] The page follows the theme, light and dark, and the accent (Settings → Appearance) right when it's changed, as other plugins' pages do. Tab reaches every row and its buttons; Esc closes the editor and the focus is back on the row.
- [ ] Sync, on two paired desktops (two instances, see 6c) with the plugin: the page's "Sync" lists the other one, off.
  On at A only: A says to switch it on there, B that A wants to sync, and no secret moves. On at B, too: both have all
  secrets, "In sync". Adding, editing and deleting on one shows on the other's open page; the delete dialog names it.
- [ ] Quit B, change a secret on A, start B: it follows. Change the same secret on both while apart: each keeps its own
  and offers "Keep this one" / "Use …'s"; either choice ends it on both.
- [ ] A server is never listed. Switching off or unpairing leaves the secrets on both.

## Knowledge Base plugin
In the dev server, `?kb` installs it with a fake graph (`?kb=empty` starts without one, `?kb=missing` without graphify).
- [ ] Install Knowledge Base → a "Knowledge" tab. Without graphify: "Install graphify" asks first (lists the commands), installs uv if missing and then graphifyy, and goes straight to "Map …" without restarting winfer. Settings (sliders) → "Update" updates graphify.
- [ ] In a repo without `graphify-out/`: "Map code" builds a code graph in seconds and the galaxy forms; "Start agent" opens your default agent (Settings → New panes; try Claude Code and Codex) in the project folder (no worktree) running graphify's skill, and the page fills in when it finishes.
- [ ] Galaxy: drag orbits, right-drag pans, scroll/pinch zooms, double-click a node flies to it (empty space fits all), it slowly spins when idle. Hover shows a card; click opens the inspector with links grouped by relation; Esc clears.
- [ ] `/` or ⌘F searches nodes and files. Path mode (or shift-click): two nodes → route with comets along it. Impact mode: red shockwave over everything that depends on the node, by depth.
- [ ] Ask bar: a question highlights the nodes graphify returns; "Ask an agent" opens one with the question. Legend: hover previews a community, click isolates and frames it.
- [ ] Insights tab: core abstractions, link quality, surprising connections (click → path), groups, communities, freshness. With dated snapshots in `graphify-out/`, the clock in the dock replays how the graph grew.
- [ ] Agents in the workspace orbit as labeled satellites near the files their terminal mentions. Ask Claude "use kb_query to find where X lives" → it calls the tool and the answer's nodes pulse in its color; kb_explain, kb_path, kb_affected, kb_report and kb_status answer too, and a project without a graph says how to build one.
- [ ] Engine (`?kb=codegraph` starts with a codegraph index; in `?kb` codegraph isn't installed): Settings (sliders) → Engine switches the project between graphify and codegraph, and the page reads that engine's graph (or offers to build/install it). "Install codegraph" asks first and runs its official installer; "Index code" runs `codegraph init`, Update runs `codegraph sync`, "Rebuild the index" `codegraph index`. Communities are folders; Insights shows core abstractions and rare links between folders; no deep build, snapshots or graph.html. The choice sticks per project; a project with only `.codegraph/` opens in codegraph by itself. Palette: "Knowledge: switch engine".
- [ ] With codegraph, agents' kb_query (explore), kb_explain (node), kb_path (answered from the graph), kb_affected (impact), kb_report and kb_status answer; kb_save says it needs graphify. No `~/.codegraph/telemetry.json` changes and no agent configs touched.
- [ ] Windows: install codegraph from the card (`install.ps1`), index, update; ask a question with `&`, `%PATH%` and quotes (kb_query and the ask bar) → answered, nothing expanded (winfer runs the bundle's node.exe, not codegraph.cmd). Galaxy communities are folders (paths with `/`).
- [ ] With "Update after agents finish" on, an agent finishing re-reads the code ~20 s later ("Built just now"). Light mode, and the browser panel open (narrow page), still look right.
