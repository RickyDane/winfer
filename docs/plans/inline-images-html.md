# Inline images and HTML in native chats

Agents can already show charts in the chat with `visualize`. This adds two more tools that work the same way, in Home and in WinferCode agent chats: `show_image` and `show_html`.

## How `visualize` works today (the path to copy)

1. **Schema**: `src-tauri/src/viz.rs::tool()`, listed by `mcp.rs::tools()`. The native app gets it through `winfer-backend`, which compiles the `src-tauri/src` modules unchanged.
2. **Transport**: the agent calls `winfer mcp-stdio`, which forwards to the app's hook server, and `mcp::dispatch` answers. `visualize` is answered right in `dispatch` (it only validates the input), so the native UI never sees it as an `mcp://call`.
3. **Persistence**: the tool call's `input` and its reply (`output`) are saved in the chat history like any other tool call (`Item::Tool`).
4. **Rendering**: `code_view.rs` notices a `visualize` tool item (`code::viz::report_of`), keeps it out of work groups, and draws it with `ui/viz.rs`. Home uses the same `CodeView`, so it draws the same way.

## Images: `show_image {path | url, caption?, alt?}`

- `dispatch` checks the file (png/jpg/gif/webp by magic bytes, at most 20 MB). It downloads http(s) URLs. It then copies the bytes into `<data>/chat-media/<sha256>.<ext>`, so the chat still shows the image after the original is moved or deleted.
- The reply says the image was shown and gives the stored path. The renderer reads that stored path from `output`, and falls back to the input's path or URL.
- **Drawing**: a card sized to the column (aspect ratio kept, at most 520 px tall), with the caption under it and `alt` as a tooltip. Clicking enlarges it in the chat's existing image preview. A button opens it in the side-panel file viewer.
- **Markdown `![](path)`**: the markdown view can already draw images, so this only adds an `image_source` resolver in `text_row` that turns local and relative paths into files. The markdown renderer itself is not touched, to avoid conflicts with Task 3.

## HTML: `show_html {html, title?, height?}`

### Decision: an offscreen render shown as an image, with click to open it interactive

| Option | Pros | Cons |
|---|---|---|
| A. A live wry/WKWebView per message, placed over the chat list | Interactive right in the chat | Native child views sit on top of GPUI. They can't be clipped to the scrolling list, so they spill over the header and composer, and they cover menus, toasts and modals. They move a frame behind on scroll, which shows as jitter. Each one costs memory and is a separate path per platform. |
| **B. A sandboxed offscreen render (headless Chromium over CDP, which already backs the browser panel and review screenshots) turned into a PNG, then click to open interactive in the side-panel webview** (chosen) | It behaves like any image, so scrolling, resizing, overlays, the list's measured heights and history all just work. It is crisp (2x). It works on every platform. The sandbox is strict and testable. | Not interactive inline: hover and animation only work in the panel. The first render takes about 1 s. It needs the browser panel's Chromium (if missing, the card falls back to "Open interactive"). |
| C. Live while fully on screen, snapshot otherwise | Interactive inline | Everything in A plus B, and content jumps at the edges during scroll. |

### Sandbox

- **Snapshot**: a throwaway Chromium browser context (no cookies or profile), a `data:` URL (opaque origin, so no file access), `Network.setBlockedURLs` for http/https/ws/file, and the CSP below in the page.
- **Interactive**: the page is written to `<data>/chat-html/<hash>/index.html`, alone in its folder, and opened in the file viewer's wry webview. That webview's `winferfile` protocol only serves the page's own folder. For chat HTML it also:
  - adds a CSP response header,
  - refuses navigation to anything outside that page,
  - drops the "open external link" IPC.
- **CSP**: `default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; media-src data: blob:; connect-src 'none'; frame-src 'none'; form-action 'none'; base-uri 'none'`. The page must be self-contained, with no CDNs.

### Theme, size and history

- **Theme**: before the agent's HTML, the page gets CSS variables (`--bg --fg --muted --accent --border --panel --card --good --warn --bad --font --mono`), a `color-scheme`, and a matching `prefers-color-scheme`. A snapshot is cached per (html hash, theme, width bucket), so switching themes re-renders it.
- **Size**: the render width is the chat column width, rounded to 64 px buckets so resizing doesn't trigger a render storm. While a new one renders, the old snapshot scales to fit. The height is `height` (80–1600) or the content's own height (capped at 900), measured from an 80 px viewport because a document is never shorter than its viewport. Content wider than the column renders whole, up to twice as wide, and is scaled down instead of cut off.
- **Persistence**: the HTML lives in the tool input (history). Snapshots are cached at `<data>/chat-html-cache/` and rebuilt on demand.

## Exposure and prompts

- Both tools are in `mcp::tools()`, so every agent with the winfer MCP server and Home's orchestrators get them. Their descriptions say when to use each one.
- They are auto-allowed like `visualize` in the Claude Code and Pi backends, since they only display things.
- `BUILTIN_PROMPT` and Home's conductor role say to use `show_image` for screenshots and images, and `show_html` for custom interactive visuals, keeping `open_file` for documents.

## Phases

1. Backend `media.rs`: specs, validation, storage, CSP page wrapper, tool schemas and dispatch, with unit tests.
2. Native images: `code/media.rs` (pure: what to show, fitting sizes) and `ui/media.rs` (row), plus wiring in `code_view` and the markdown resolver, with tests.
3. Native HTML: the CDP render in `browser/mod.rs`, the snapshot cache and the row, viewer sandbox hardening, with tests.
4. Prompts, a check with a temporary HOME build and screenshots, then commit.

## Outcome

- **Done as planned.** Snapshots use their own Chromium instance id (`winfer-chat-html`) in a throwaway context, so they never touch the user's tabs or cookies.
- **Checked visually** with `WINFER_NATIVE_CODE_DEMO=media` under a temporary HOME. The demo page includes a sandbox probe, and it reports "file blocked, network blocked" both in the snapshot and in the interactive viewer.
- **Debug aids added**:
  - `WINFER_NATIVE_DEMO_GATE=1` pauses the media demo after the image.
  - `WINFER_NATIVE_VIEW=workspace` starts the app on a given view.
- **Known limits**:
  - Images from a chat with a paired machine aren't drawn: they're kept on that machine.
  - The Tauri app lists the tools too, but it shows them as ordinary tool rows.
  - Markdown images are drawn at their natural size, up to the column width, with no click to enlarge, because the markdown renderer itself is left alone.
