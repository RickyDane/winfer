# UI polish (v2): shared brief for implementation agents

Build the approved mockup into the **native** winfer app (Rust + gpui, `native/`). Tauri (`src/`, `src-tauri/`) is deprecated: don't touch it.
Look: premium, clean, few colours, consistent spacing/alignment, fitting icons, coherent UX.

## Source of truth (read from the MAIN checkout by absolute path; untracked, never commit or edit)
- `/Users/rickyperlick/Coding/winfer/mockups/ui-polish/v2.src.html`: CSS tokens at the top (`:root`), then CSS per area, icon `<symbol>`s (~line 896), markup templates and JS. Search it, don't read it whole.
- Built, clickable app: http://127.0.0.1:8791/v2.html (a static server already runs; open in winfer's browser, reuse the open tab). "Demo" button bottom right switches thread/composer states. If you screenshot it, save under your worktree's `.playwright-mcp/`.
- Current app before the change: `/Users/rickyperlick/Coding/winfer/mockups/ui-polish/current/*.png`.

## User decisions (binding; don't reintroduce removed things)
- Sidebar threads: PR link (#number, PR icon, dashed icon for drafts) top-right on the first row, no border, no dot; its text colour shows check status (green passed, amber running, red failed). Settings button uses a real cog icon.
- Thread header: changes button shows only "+N −M" (no icon, no word "Changes"); no Merge button; finished threads have no "Review changes · Merge" line.
- Composer: mode button icon-only (tooltip "Mode: X"); model chip "Sonnet 5.5 · High".
- Model picker: provider icons column left (full height); search at top of the model list with no border/background; no $ cost levels; right column "Effort" with signal-bar icons + labels, None at bottom → Ultra at top, rows centred; Ultracode button at the bottom of the effort column, 6px from bottom/right edges. Mode picker icons without background tiles.
- Usage popup: compact (~360px wide); accounts numbered 1,2,3 in front of limit bars, account email small and dimmer underneath; no plan tags, no "in use" text, no account highlight.
- Usage & limits page: provider filter as an icon tab bar ("All" + icons, tooltips); Limits grouped per provider with a consolidated row when >1 account (accounts fold under it); default Lines view with Lines/Bars tab bar; per-account rows also in Lines view; no CSV download.
- Agent questions take over the composer (step name, "2 of 3" dashes, ×; compact option rows with number keys; "Or type your own answer…"; Back / Skip / send = Next or ✓). Thread shows one line "Waiting for your answers…", afterwards "✓ Answered N questions". No "who is asking" label.
- Panes: no "home · N panes" header and no broadcast field (dropped for now). Panes never collapse to one line; with the side panel open they stack, all fully visible. Panes can be reorganised by drag and drop on the header (drop-zone highlight by nearest edge: top/bottom stacks, left/right beside).

## Rules
- If the mockup conflicts with how the app really works, or something isn't feasible, don't guess or fake data: keep the current behaviour for that bit and list it under "Conflicts" in your final report, with options.
- Don't remove features the mockup simply doesn't show; keep them reachable. Only remove what the decisions above remove.
- No new hard-coded hex colours or magic sizes: use the tokens from `theme.rs`. Keep all themes (including light ones) working.
- Match surrounding code style. Keep your diff to your area so parallel agents don't conflict.
- Commit on your worktree branch with clear messages when done. Never push, never merge into main, never commit `mockups/` or screenshots.

## Build, test, look
- Your worktree has no build cache: if `native/target` is missing, clone it first (APFS copy-on-write, cheap): `cp -cR /Users/rickyperlick/Coding/winfer/native/target <your worktree>/native/target`.
- In `native/`: `cargo build -p winfer-app` and `cargo test` for the crates you touched. Both must be green (if something already fails on the base commit, say so).
- Run your build with throwaway data and the scripted demos so no login is needed (env vars: `native/README.md` "Development aids"), e.g. `WINFER_NATIVE_IDENTIFIER=dev.winfer.uipolish.<area> WINFER_VAULT_FILE=/tmp/uipolish-<area>.vault WINFER_NATIVE_CODE_DEMO=1 WINFER_NATIVE_SPAWN=shell,winfer target/debug/winfer-native` (check the spawn ids in the code). Start it with winfer's bg tool.
- Screenshot only your app's window: find its window id for your PID (small swift script using `CGWindowListCopyWindowInfo`), then `screencapture -x -o -l <id> out.png`. Compare with the mockup and fix differences. If demo mode can't show a state you need, add a small debug-only demo variant.
- **The user's installed winfer is running and you run inside it.** Never `pkill`/`killall` by name; stop only the processes you started (bg stop). Don't touch its data.

## Final report (short)
What changed, build/test result, which screenshots you compared (paths), and "Conflicts / not done".

## Stage 2 (area agents)
- First command in your worktree: `git merge --ff-only ui-polish` (the stage 1 foundation). Don't touch the `ui-polish` branch itself; the orchestrator merges.
- Foundation API: `crate::theme` has `T_XS..T_XL`, `R_SM/R_MD/R_LG`, `SP_1..SP_7` (2..14), `H_BTN/H_BTN_SM/H_CHIP/H_INPUT/H_NAV/H_TITLEBAR/H_HEADER`, `ICON/ICON_SM/ICON_XS`, `Colors{..,accent_soft,float,idle,ink,scrim,shadow}`, `c.soft(color)`, `theme::alpha`, `theme::brand`. Mockup `--line/--line-2` = `border/border_strong`.
- `crate::ui::kit`: `icon_button(c,id,small)`, `button(c,id,Look::Ghost|Line|Primary)`, `chip(c,id,on)`, `segmented(c)`+`segment(c,id,on)`, `signal_bars(c,filled,bars,height,on)`, `tip(text)`.
- Icons: `AppIcon::{Gear,Pr,PrDraft,ModeAsk,ModeEdit,ModePlan,ModeYolo,Worktree,Agent,Diff}` (assets.rs, assets/line/); the rest are Lucide `gpui_kit::assets::IconName`.
- Hover/line/active colours are intentionally solid. Sizes between scale steps (10.5/11.5/12.5) in your area: snap them to the mockup's value.
- Other area agents work in parallel (sidebar+titlebar / thread+composer+pickers+questions / usage / panes). Stay in your files; if you must touch a shared file (root.rs, kit.rs, theme.rs, code_view.rs), keep the hunk small and name it in your report.
