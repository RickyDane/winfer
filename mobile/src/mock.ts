// `?mock=1`: an in-memory desktop so the UI runs without relay or winfer.
import { BaseClient } from "./client";
import { MockPanel } from "./mockPanel";
import { MockCloud } from "./mockCloud";
import { MockTranscripts } from "./mockTranscripts";
import type { ConnectedMachine, DesktopMsg, HomeTask, Message, ModelOption, Pane, PhoneMsg, Provider, Workspace } from "./protocol";
import { shownText } from "./upload";

const now = Date.now();
const min = 60_000;

const LEVELS = ["default", "low", "medium", "high", "xhigh", "max"];
const task = (number: number, stage: HomeTask["stage"], goal: string, more: Partial<HomeTask> = {}): HomeTask => ({
  id: `task-${number}`,
  number,
  goal,
  stage,
  workspace: "winfer",
  summary: "",
  mode: "light",
  panes: [],
  machine: null,
  remotePane: null,
  updatedAt: now - number * 4 * min,
  ...more,
});

/** In the desktop's order: open ones first (newest first), then the recently done. */
const TASKS: HomeTask[] = [
  task(9, "needs-you", "Decide how database migrations roll back", {
    name: "Database migrations",
    workspace: "api",
    workspaceId: "w-api",
    panes: ["p-q"],
    summary: "Waiting for your pick: reversible or forward-only.",
    updatedAt: now - 3 * min,
  }),
  task(8, "running", "Build the relay worker with Durable Objects", {
    name: "Relay worker",
    workspace: "winfer-mobile-app",
    workspaceId: "w-mobile",
    panes: ["p-relay"],
    updatedAt: now - 5 * min,
  }),
  task(7, "checking", "Refactor auth and cover it with tests", {
    name: "Auth refactor",
    workspace: "winfer",
    workspaceId: "w-winfer",
    mode: "fork",
    panes: ["p-auth", "p-wc"],
    orchestrator: "home-task-task-7",
    orchestratorState: {
      status: "working",
      message: "Reviewing auth tests",
      request: null,
      reply: null,
      config: { model: "claude/opus", label: "Opus 5.5", effort: "high", efforts: LEVELS, mode: "Autopilot", yolo: true, cwd: "/Users/me/code/winfer", branch: "main" },
      background: [],
      updatedAt: now - 9 * min,
    },
    summary: "Reviewer is running the auth suite.",
    updatedAt: now - 9 * min,
  }),
  task(6, "failed", "Draft the release notes on the build server", {
    name: "Release notes",
    mode: "remote",
    workspace: "mock-server/winfer",
    machine: "Mock server 1",
    remotePane: "p-remote",
    summary: "The changelog script exited with an error.",
    updatedAt: now - 14 * min,
  }),
  task(5, "planning", "Plan the offline cache for the phone app, including how stale transcripts are shown and when they're dropped", {
    name: "Offline cache plan",
    mode: "fork",
    workspace: "winfer-mobile-app",
    workspaceId: "w-mobile",
    orchestrator: "home-task-task-5",
    orchestratorState: {
      status: "needs-input",
      message: "How long should offline transcripts stay cached?",
      request: {
        kind: "question",
        text: "How long should offline transcripts stay cached on the phone?",
        options: [
          { n: 1, label: "24 hours", detail: "Keep storage minimal, always fresh" },
          { n: 2, label: "7 days", detail: "Read recent tasks even without signal" },
          { n: 3, label: "Type something." },
        ],
      },
      reply: null,
      config: { model: "claude/sonnet", label: "Sonnet 5.5", effort: "medium", efforts: LEVELS, mode: "Autopilot", yolo: true },
      background: [],
      updatedAt: now - 18 * min,
    },
    updatedAt: now - 18 * min,
  }),
  task(4, "ready", "Document phone pairing in the README", {
    name: "Phone pairing docs",
    workspaceId: "w-winfer",
    panes: ["p-docs", "p-wc"],
    summary: "README updated; ready to merge.",
    updatedAt: now - 25 * min,
  }),
  task(3, "running", "Run the nightly benchmarks", {
    name: "Nightly benchmarks",
    mode: "remote",
    workspace: "mac-mini/bench",
    machine: "mac-mini",
    updatedAt: now - 40 * min,
  }),
  task(2, "merged", "Fix the tab bar on narrow phones", {
    name: "Fix narrow tab bar",
    summary: "Merged into main.",
    updatedAt: now - 120 * min,
  }),
  task(1, "cancelled", "Try a different icon set", { updatedAt: now - 26 * 60 * min }),
];

const REMOTE_PANE: Pane = {
  id: "p-remote",
  workspaceId: "w-winfer",
  title: "Task 6 · release notes",
  workspace: "winfer",
  provider: "winfer",
  status: "error",
  message: "The changelog script exited with an error.",
  updatedAt: now - 14 * min,
  request: null,
  reply: null,
};

/** The desktop's WinferCode modes, as `config.modes` lists them. */
const MODES_DESKTOP = [
  { id: "ask", label: "Ask", hint: "Ask before edits, commands and network" },
  { id: "auto-edit", label: "Auto-edit", hint: "File edits go through; commands still ask" },
  { id: "plan", label: "Plan", hint: "Read-only: plan without changing anything" },
  { id: "yolo-plan", label: "Autopilot plan", hint: "Plan; tools run without approval" },
  { id: "yolo", label: "Autopilot", hint: "Nothing asks" },
];

/** Every protocol extension (`?mock=1&legacy=1`: none, as an older desktop). */
const FEATURES = ["pr", "mode", "ultracode", "start.worktree", "start.files", "form", "plan", "stats", "changes", "usage.accounts", "push.prefs", "transcripts", "pictures", "machines", "cloud", "settle"];
const legacy = () => typeof location !== "undefined" && new URLSearchParams(location.search).has("legacy");

/** The demo thread's changed files and a diff per file. */
const CHANGED = [
  { path: "native/src/theme.rs", kind: "M" as const, add: 48, del: 3 },
  { path: "native/src/ui/sidebar.rs", kind: "M" as const, add: 61, del: 74 },
  { path: "native/src/ui/tokens.rs", kind: "A" as const, add: 112, del: 0 },
  { path: "native/src/ui/old_colors.rs", kind: "D" as const, add: 0, del: 40 },
];
const DIFF = `diff --git a/native/src/theme.rs b/native/src/theme.rs
--- a/native/src/theme.rs
+++ b/native/src/theme.rs
@@ -1,6 +1,18 @@
 use gpui::{rgb, Hsla};
 
+/// Type scale: five sizes, one per role.
+pub struct Type {
+    pub xs: f32, pub sm: f32, pub md: f32,
+    pub lg: f32, pub xl: f32,
+}
+
+pub const TYPE: Type = Type { xs: 11.0, sm: 12.0, md: 13.0, lg: 15.0, xl: 20.0 };
+
+pub fn space(n: u8) -> f32 { n as f32 * 4.0 }
+
 pub struct Colors {
-    pub radius: f32,
-    pub radius_lg: f32,
-    pub gap: f32,
+    pub accent: Hsla,
 }
`;

const PANES: Pane[] = [
  {
    id: "p-home",
    workspaceId: "",
    title: "Home",
    workspace: "All workspaces",
    provider: "winfer",
    status: "needs-input",
    message: "Which of the open tasks should go first?",
    updatedAt: now - 2 * min,
    request: null,
    reply: null,
    model: "claude/opus",
    home: true,
    tasks: TASKS,
    config: { model: "claude/opus", label: "Opus 5.5", effort: "high", efforts: LEVELS, mode: "Autopilot", modeId: "yolo", modes: MODES_DESKTOP, yolo: true, ultracode: false, ultracodeOk: true, cwd: "/Users/me/.winfer/home" },
  },
  {
    id: "p-auth",
    workspaceId: "w-winfer",
    title: "claude · auth refactor",
    workspace: "winfer",
    provider: "claude",
    status: "needs-input",
    message: "Allow Bash: pnpm test src/features/auth?",
    updatedAt: now - 1 * min,
    request: { kind: "approval", text: "Bash(pnpm test src/features/auth)\nRun the auth test suite" },
    reply: null,
    pr: { number: 415, title: "Auth store as zustand slices", url: "https://github.com/example/winfer/pull/415", state: "draft", checks: null },
  },
  {
    id: "p-docs",
    workspaceId: "w-winfer",
    title: "codex · docs",
    workspace: "winfer",
    provider: "codex",
    status: "done",
    message: "Updated README with the mobile pairing section.",
    updatedAt: now - 6 * min,
    request: null,
    reply: "Updated README with the mobile pairing section.",
    pr: { number: 409, title: "Fix login redirect", url: "https://github.com/example/winfer/pull/409", state: "open", checks: "passed" },
  },
  {
    id: "p-relay",
    workspaceId: "w-mobile",
    title: "claude · relay worker",
    workspace: "winfer-mobile-app",
    provider: "claude",
    status: "working",
    message: "Running wrangler dev…",
    updatedAt: now - 20_000,
    request: null,
    reply: null,
    background: [
      { id: "t-explore", kind: "agent", title: "Find the relay's auth checks", label: "Explore · Haiku 4.5", detail: "Grep \"verifyToken\" in src/", startedAt: now - 74_000 },
      { id: "t-review", kind: "agent", title: "Review the worker diff", label: "general-purpose", detail: "Read src/worker.ts", startedAt: now - 31_000 },
      { id: "t-dev", kind: "shell", title: "wrangler dev", label: "shell", detail: "Local worker for testing the relay", startedAt: now - 5 * min },
      { id: "t-ci", kind: "shell", title: "CI run #1284", label: "persistent", detail: "Waits for the release build", startedAt: now - 21 * min },
    ],
  },
  {
    id: "p-q",
    workspaceId: "w-api",
    title: "opencode · schema",
    workspace: "api",
    provider: "opencode",
    status: "needs-input",
    message: "Should migrations be reversible?",
    updatedAt: now - 3 * min,
    request: {
      kind: "question",
      text: "Should migrations be reversible, or forward-only?",
      options: [
        { n: 1, label: "Reversible", detail: "Every migration ships an up and a down step" },
        { n: 2, label: "Forward-only", detail: "Simpler; roll back by writing a new migration" },
        { n: 3, label: "Mixed", detail: "Reversible for schema, forward-only for data" },
        { n: 4, label: "Type something." },
      ],
      form: {
        id: "f-schema",
        offset: 0,
        questions: [
          { header: "Rollback", question: "Should migrations be reversible, or forward-only?", multi: false, options: [{ label: "Reversible", detail: "Every migration ships an up and a down step" }, { label: "Forward-only", detail: "Simpler; roll back by writing a new migration" }, { label: "Mixed", detail: "Reversible for schema, forward-only for data" }] },
          { header: "Seed data", question: "Seed the dev database on migrate?", multi: false, options: [{ label: "Yes", detail: "Load fixtures after every migrate" }, { label: "No" }] },
          { header: "Naming", question: "How should migration files be named?", multi: false, options: [{ label: "Timestamp", detail: "20261210_1405_add_usage.sql" }, { label: "Sequence", detail: "0042_add_usage.sql" }] },
        ],
      },
    },
    reply: null,
  },
  {
    id: "p-ui",
    workspaceId: "w-winfer",
    title: "UI polish · tokens",
    workspace: "winfer",
    provider: "winfer",
    status: "working",
    message: "Sweeping pane_header.rs",
    updatedAt: now - 10_000,
    request: null,
    reply: null,
    branch: "task/ui-polish-tokens",
    config: { model: "claude/sonnet", label: "Sonnet 5.5", effort: "high", efforts: LEVELS, mode: "Auto-edit", modeId: "auto-edit", modes: MODES_DESKTOP, yolo: false, ultracode: false, ultracodeOk: true, cwd: "/Users/me/code/winfer", branch: "task/ui-polish-tokens" },
    pr: { number: 412, title: "UI polish · tokens", url: "https://github.com/example/winfer/pull/412", state: "open", checks: "running" },
    plan: [
      { text: "Add Type, Space and Radius to theme.rs", status: "completed" },
      { text: "Replace the hex literals with theme colours", status: "completed" },
      { text: "Sweep sidebar, pane headers and settings", status: "in_progress" },
      { text: "Screenshot every view against the mockup", status: "pending" },
    ],
    stats: { in: 48_200, out: 18_034, cached: 82, tps: 120, ms: 271_000, live: true },
  },
  {
    id: "p-haiku",
    workspaceId: "w-winfer",
    title: "winfer code · search",
    workspace: "winfer",
    provider: "winfer",
    model: "claude/claude-haiku-5-5",
    status: "working",
    message: "Searching the sources…",
    updatedAt: now - 40_000,
    request: null,
    reply: null,
  },
  {
    id: "p-sol",
    workspaceId: "w-api",
    title: "winfer code · migrations",
    workspace: "api",
    provider: "winfer",
    model: "codex/gpt-6.1-sol",
    status: "working",
    message: "Writing the down steps…",
    updatedAt: now - 50_000,
    request: null,
    reply: null,
  },
  {
    id: "p-gemini",
    workspaceId: "w-winfer",
    title: "winfer code · theme",
    workspace: "winfer",
    provider: "winfer",
    model: "agy/gemini-4-pro",
    status: "working",
    message: "Checking the light palette…",
    updatedAt: now - 55_000,
    request: null,
    reply: null,
  },
  {
    id: "p-wc",
    workspaceId: "w-winfer",
    title: "winfer code · mobile",
    workspace: "winfer",
    provider: "winfer",
    status: "idle",
    message: null,
    updatedAt: now - 30 * min,
    request: null,
    reply: null,
    config: { model: "claude/sonnet", label: "Sonnet 5.5", effort: "high", efforts: LEVELS, mode: "Autopilot", modeId: "yolo", modes: MODES_DESKTOP, yolo: true, ultracode: true, ultracodeOk: true, cwd: "/Users/me/code/winfer", branch: "main" },
  },
  {
    id: "p-idle",
    workspaceId: "w-winfer",
    title: "shell",
    workspace: "winfer",
    provider: null,
    status: "idle",
    message: null,
    updatedAt: now - 60 * min,
    request: null,
    reply: null,
  },
  {
    id: "p-settled",
    workspaceId: "w-api",
    title: "claude · rate limits",
    workspace: "api",
    provider: "claude",
    status: "done",
    message: null,
    updatedAt: now - 30 * 60 * min,
    request: null,
    reply: "The limiter counts per token now.",
    settled: true,
  },
  {
    id: "p-archived",
    workspaceId: "w-winfer",
    title: "codex · old importer",
    workspace: "winfer",
    provider: "codex",
    status: "idle",
    message: null,
    updatedAt: now - 72 * 60 * min,
    request: null,
    reply: null,
    archived: true,
  },
];

const MODELS: ModelOption[] = [
  { id: "claude/opus", name: "Opus 5.5", detail: "Most capable, for complex work", efforts: LEVELS },
  { id: "claude/sonnet", name: "Sonnet 5.5", detail: "Best everyday balance of speed and skill", efforts: LEVELS },
  { id: "claude/haiku", name: "Haiku 5", detail: "Fastest, for quick answers", efforts: [] },
  { id: "codex/gpt-5.4", name: "GPT-5.4", detail: "Strong reasoning and code edits", efforts: ["default", "low", "medium", "high", "xhigh"] },
  { id: "agy/gemini-4-neon", name: "Gemini 4 Neon", detail: "Fast multimodal coding model", efforts: ["default", "low", "medium", "high"] },
];

const PROVIDER_MODELS: Record<string, { models: ModelOption[]; defaultModel?: string; defaultEffort?: string; defaultEfforts?: string[] }> = {
  winfer: { models: MODELS, defaultModel: "claude/sonnet", defaultEffort: "high", defaultEfforts: LEVELS },
  claude: {
    models: [
      { id: "opus", name: "Opus 5.5", detail: "Most capable, for complex work", efforts: LEVELS },
      { id: "sonnet", name: "Sonnet 5.5", detail: "Best everyday balance of speed and skill", efforts: LEVELS },
      { id: "haiku", name: "Haiku 5", detail: "Fastest, for quick answers", efforts: [] },
    ],
    defaultModel: "sonnet",
    defaultEfforts: LEVELS,
  },
  codex: {
    models: [
      { id: "gpt-5.4", name: "GPT-5.4", detail: "Flagship coding model", efforts: ["default", "low", "medium", "high", "xhigh"] },
      { id: "gpt-5.4-mini", name: "GPT-5.4 Mini", detail: "Quick edits and triage", efforts: ["default", "low", "medium", "high"] },
    ],
    defaultModel: "gpt-5.4",
    defaultEfforts: ["default", "low", "medium", "high", "xhigh"],
  },
  opencode: {
    models: [{ id: "sonnet", name: "Claude Sonnet", detail: "Default OpenCode model", efforts: [] }],
    defaultModel: "sonnet",
    defaultEfforts: [],
  },
};

const WORKSPACES: Workspace[] = [
  { id: "w-winfer", name: "winfer", active: true },
  { id: "w-mobile", name: "winfer-mobile-app", active: false },
  { id: "w-api", name: "api", active: false },
  { id: "w-site", name: "website", active: false },
];

const PROVIDERS: Provider[] = [
  { id: "winfer", name: "winfer code" },
  { id: "claude", name: "Claude Code" },
  { id: "codex", name: "Codex" },
  { id: "opencode", name: "OpenCode" },
];

const m = (id: string, role: Message["role"], text: string, ago: number, tool?: string): Message => ({
  id,
  role,
  text,
  tool,
  ts: now - ago * min,
});

const THREADS: Record<string, Message[]> = {
  "p-ui": [
    m("u1", "user", "Add a token layer to theme.rs (type, spacing, radius) and sweep the sidebar to use it. Ask before touching icons.", 5),
    m("u2", "assistant", "The theme has colour tokens but no scale for type, spacing or radius: 9 font sizes and 56 hex literals across `ui/`.", 4.8),
    { ...m("u3", "tool", "native/src/theme.rs", 4.6, "Edit"), state: "done", ended: now - 4.5 * min },
    { ...m("u4", "tool", "native/src/ui/sidebar.rs", 4.4, "Edit"), state: "done", ended: now - 4.2 * min },
    { ...m("u5", "tool", "cargo test -p winfer-app", 4.1, "Bash"), state: "done", ended: now - 3.2 * min },
    m("u6", "assistant", "Tokens are in and tests pass; the numbers are in the [report](docs/Q4 report.pdf) (`docs/broken.pdf` was a bad export). Now the pane headers and settings.", 3),
    { ...m("u7", "tool", "native/src/ui/pane_header.rs", 0.3, "Edit"), state: "running" },
  ],
  "p-auth": [
    m("1", "user", "Refactor the auth store to use zustand slices and keep the token refresh logic intact.", 14),
    m("2", "assistant", "I'll start by reading the current store and its callers.", 13),
    { ...m("3", "tool", "src/stores/auth.ts", 13, "Read"), state: "done", ended: now - 12.9 * min },
    { ...m("4", "tool", "\"useAuth\" — 14 matches", 12.9, "Grep"), state: "done", ended: now - 12.8 * min },
    { ...m("4b", "tool", "src/stores/session.ts", 12.8, "Read"), state: "done", ended: now - 12.6 * min },
    { ...m("4c", "tool", "src/features/auth/refresh.ts", 12.6, "Read"), state: "done", ended: now - 12.4 * min },
    m(
      "5",
      "assistant",
      "The store mixes **session state** and **refresh timers**. Plan:\n\n1. Split into `sessionSlice` and `refreshSlice`\n2. Move `scheduleRefresh()` into the refresh slice\n3. Keep the public `useAuth()` hook unchanged\n\n```ts\nexport const useAuth = create<AuthState>()((...a) => ({\n  ...sessionSlice(...a),\n  ...refreshSlice(...a),\n}));\n```",
      11,
    ),
    { ...m("5a", "notice", "Micro-compacted: trimmed 38 KB of old tool output.", 10), kind: "microcompact" },
    { ...m("5b", "notice", "Context compacted.", 8), kind: "compact" },
    { ...m("5c", "notice", "Account \"Work\" is out of usage for 2h 15m; continuing on \"Personal\".", 7), kind: "account" },
    { ...m("6", "tool", "src/stores/auth.ts (+48 −31)", 6, "Edit"), state: "done", ended: now - 5.9 * min },
    m("7", "assistant", "Refactor done. I'd like to run the auth tests to confirm nothing regressed.", 1),
  ],
  "p-docs": [
    { ...m("1", "user", "Add a section on pairing the phone app to the README, with this screen.\n[File: pairing.png]", 9), images: [{ name: "pairing.png" }] },
    { ...m("2", "tool", "README.md (+22)", 7, "Edit"), state: "done", ended: now - 6.9 * min },
    {
      ...m("2b", "tool", "Build time report", 6.5, "visualize"),
      state: "done",
      report: {
        title: "Build time report",
        subtitle: "cargo build --timings, release",
        blocks: [
          { type: "stats", title: null, caption: null, span: null, items: [{ label: "Median", value: "41s", delta: "-8%", note: null }, { label: "Slowest", value: "2m 04s", delta: "+12%", note: "winfer-app" }] },
          { type: "bar", title: "Seconds per crate", caption: null, span: null, labels: ["core", "ui", "backend", "relay"], series: [{ name: "build", values: [12, 29, 21, 6] }], horizontal: true, stacked: false, unit: "s" },
          { type: "bar", title: "Cold vs warm", caption: null, span: null, labels: ["core", "ui", "backend"], series: [{ name: "cold", values: [12, 29, 21] }, { name: "warm", values: [3, 8, 5] }], horizontal: false, stacked: false, unit: null },
          { type: "line", title: "Trend", caption: "Last 6 builds", span: null, labels: ["1", "2", "3", "4", "5", "6"], series: [{ name: "s", values: [52, 49, 47, 44, 45, 41] }], area: true, unit: "s" },
          { type: "pie", title: "Language", caption: null, span: null, slices: [{ label: "Rust", value: 80 }, { label: "TS", value: 20 }], ring: true, center: { value: "100k", label: "lines" }, unit: null },
          { type: "table", title: null, caption: null, span: null, columns: [{ label: "Crate", align: "left" }, { label: "Time", align: "right" }], rows: [["core", "12"], ["ui", "29"]] },
          { type: "progress", title: null, caption: null, span: null, items: [{ label: "Coverage", value: 72, max: 100 }] },
        ],
      },
    },
    m(
      "3",
      "assistant",
      "Updated README with the mobile pairing section.\n\n![The pairing screen](docs/pairing.png)\n\n| Step | Where | What happens |\n|---|:---:|---:|\n| Scan | Phone | Opens `winfer.dev/#p=…` and stores the key |\n| Confirm | Desktop | Shows the phone's name, ~5 s |\n| Done | Both | **Paired** |",
      6,
    ),
  ],
  "p-relay": [
    m("1", "user", "Build the relay worker with Durable Objects.", 4),
    m("2", "assistant", "Scaffolding `relay/` with a hibernatable WebSocket Durable Object.", 3),
    { ...m("3", "tool", "pnpm wrangler dev", 2.5, "Bash"), desc: "Start wrangler dev server", state: "running", background: true },
    { ...m("4", "tool", "Explore the Durable Object docs", 2, "Agent"), state: "running", background: true },
    { ...m("5", "tool", "relay/src/index.ts", 1, "Read"), state: "done", ended: now - 0.9 * min },
    { ...m("6", "tool", "pnpm vitest run", 0.2, "Bash"), desc: "Run relay unit tests", state: "running" },
  ],
  "p-q": [
    m("1", "user", "Draft the schema for the usage tables.", 5),
    m("2", "assistant", "Draft ready in `db/schema.sql`. Should migrations be reversible, or forward-only?", 3),
  ],
  "home-task-task-7": [
    m("1", "user", "Refactor auth and cover it with tests.", 16),
    m("2", "assistant", "I've split the work across two agents: **claude · auth refactor** is refactoring `src/stores/auth.ts`, and **winfer code · mobile** is standing by to verify the session refresh flow.", 14),
    { ...m("3", "notice", "claude · auth refactor needs approval to run pnpm test src/features/auth", 1), kind: "event", event: "needs-input", detail: "Allow Bash: pnpm test src/features/auth?" },
    m("4", "assistant", "The refactor is ready — approve the test run on **claude · auth refactor** (or switch to it above) so I can finish verification.", 0.5),
  ],
  "home-task-task-5": [
    m("1", "user", "Plan the offline cache for the phone app, including how stale transcripts are shown and when they're dropped.", 19),
    m("2", "assistant", "Before spawning an implementation agent, let's lock in the cache retention window for transcripts saved on the phone.", 18),
  ],
  "p-remote": [
    m("1", "user", "Draft the release notes on the build server.", 16),
    { ...m("2", "tool", "scripts/changelog.sh --since v0.9.0", 15, "Bash"), state: "failed", ended: now - 14.5 * min },
    m("3", "assistant", "The changelog script exited with code 1 because tag `v0.9.0` wasn't fetched on the build server. Fetch tags and re-run?", 14),
  ],
  "p-idle": [],
};

/** What the demo computer is connected to; a server says less of them. */
function connectedMachines(server: boolean): ConnectedMachine[] {
  const now = Date.now();
  const all: ConnectedMachine[] = [
    { id: "studio", name: "Mac Studio", server: false, online: true, via: "lan", rttMs: 3, lastSeen: now, system: "macOS 26.1 · arm64", version: "0.1.114", update: null, cpu: 24, memory: [38e9, 64e9], disk: [620e9, 1000e9], threads: 5, working: 2, waiting: 1 },
    { id: "agents", name: "agents", server: true, online: true, via: "relay", rttMs: 41, lastSeen: now, system: "Debian 13 · x64", version: "0.1.112", update: "0.1.114", cpu: 7, memory: [1.9e9, 8e9], disk: [12e9, 40e9], threads: 1, working: 0, waiting: 0 },
    { id: "nightly", name: "nightly", server: true, online: false, via: null, rttMs: null, lastSeen: now - 5 * 3_600_000, system: "Debian 13 · x64", version: "0.1.110", update: null, cpu: null, memory: null, disk: null, threads: 2, working: 0, waiting: 0 },
  ];
  return server ? all.slice(0, 1).map(({ id, name, server, online, via, rttMs, lastSeen }) => ({ id, name, server, online, via, rttMs: rttMs && rttMs + 20, lastSeen })) : all;
}

export class MockClient extends BaseClient {
  readonly name: string;
  private server: boolean;
  private panes: Pane[];
  private threads: Record<string, Message[]> = structuredClone(THREADS);
  private n = 100;
  private panel = new MockPanel((msg) => this.apply(msg));
  private said = new MockTranscripts((msg) => this.apply(msg));
  private cloud: MockCloud;
  private pushPrefs: Record<string, boolean> = { needs: true, ready: true, error: true };
  private autoSwitch = true;

  fire(msg: PhoneMsg) {
    this.panel.handle(msg);
  }

  /** `server`: a winferd machine, which has no Home but runs a desktop's remote task. */
  constructor(name = "Mock desktop", server = false) {
    super();
    this.name = name;
    this.server = server;
    this.cloud = new MockCloud(name);
    this.panes = (server ? [...PANES.filter((p) => !p.home), REMOTE_PANE] : PANES).map((p) => structuredClone(p));
    // An older desktop: none of the protocol extensions' fields.
    if (legacy())
      for (const p of this.panes) {
        delete p.pr;
        delete p.plan;
        delete p.stats;
        if (p.request) delete p.request.form;
        if (p.config) for (const k of ["modeId", "modes", "ultracode", "ultracodeOk"] as const) delete p.config[k];
      }
    setTimeout(() => {
      this.set({ socket: "open", desktopOnline: true });
      this.apply({
        t: "welcome",
        desktop: this.name,
        version: "mock",
        vapidPublicKey: "",
        server,
        ...(!legacy() && { features: FEATURES.filter((f) => f !== "cloud" || !server), pushCategories: ["needs", "ready", "error"], pushPrefs: { ...this.pushPrefs } }),
      });
      this.apply(this.mirror());
    }, 150);
    // A live event so the island, FLIP re-order and ring animate in the demo.
    setTimeout(() => {
      this.push("p-relay", { role: "tool", text: "Bash npx wrangler deploy", tool: "Bash" });
      this.update("p-relay", { status: "needs-input", message: "Allow Bash: npx wrangler deploy?", request: { kind: "approval", text: "Bash(npx wrangler deploy)\nDeploy the relay to Cloudflare" } });
    }, 7000);
  }

  private mirror(id?: string): DesktopMsg {
    return { t: "panes", id, panes: this.panes.map((p) => structuredClone(p)), workspaces: WORKSPACES, providers: PROVIDERS, defaultProvider: "claude" };
  }

  private findOrchTask(id: string): { home: Pane; task: HomeTask } | null {
    for (const p of this.panes) {
      if (!p.home || !p.tasks) continue;
      const task = p.tasks.find((t) => t.orchestrator === id);
      if (task) return { home: p, task };
    }
    return null;
  }

  private update(id: string, patch: Partial<Pane>) {
    const pane = this.panes.find((p) => p.id === id);
    if (pane) {
      Object.assign(pane, patch, { updatedAt: Date.now() });
      this.apply({ t: "status", pane: structuredClone(pane) });
      return;
    }
    const orch = this.findOrchTask(id);
    if (!orch) return;
    const prev = orch.task.orchestratorState ?? { status: "idle" as const, message: null, request: null, reply: null, config: null, background: [] };
    orch.task.orchestratorState = {
      ...prev,
      ...(patch.status !== undefined && { status: patch.status }),
      ...(patch.message !== undefined && { message: patch.message }),
      ...(patch.request !== undefined && { request: patch.request }),
      ...(patch.reply !== undefined && { reply: patch.reply }),
      ...(patch.config !== undefined && { config: patch.config }),
      ...(patch.background !== undefined && { background: patch.background }),
      updatedAt: Date.now(),
    };
    orch.task.updatedAt = Date.now();
    this.apply({ t: "status", pane: structuredClone(orch.home), silent: true });
  }

  private push(id: string, msg: Omit<Message, "id" | "ts">) {
    (this.threads[id] ??= []).push({ ...msg, id: String(++this.n), ts: Date.now() });
  }

  private finishLater(id: string, reply: string) {
    setTimeout(() => this.push(id, { role: "tool", text: "Bash pnpm test", tool: "Bash", state: "running" }), 500);
    setTimeout(() => {
      const t = [...(this.threads[id] ?? [])].reverse().find((x) => x.role === "tool" && x.state === "running" && !x.background);
      if (t) t.state = "done";
    }, 1800);
    setTimeout(() => {
      this.push(id, { role: "assistant", text: reply });
      this.update(id, { status: "done", message: reply, reply, request: null });
    }, 2200);
  }

  async request(msg: PhoneMsg): Promise<DesktopMsg> {
    await new Promise((r) => setTimeout(r, 120));
    const id = String(++this.n);
    const panel = this.panel.handle(msg);
    if (panel) return panel.error ? { t: "ack", id, ok: false, error: panel.error } : { t: "ack", id, ok: true, value: panel.value };
    switch (msg.t) {
      case "hello":
      case "panes.get":
        this.apply(this.mirror());
        return this.mirror(id);
      case "usage.get": {
        const now = Date.now();
        const h = 3_600_000;
        const range = msg.range ?? "7d";
        const scale = range === "24h" ? 0.22 : range === "30d" ? 3.8 : range === "90d" ? 10.4 : 1;
        const count = range === "24h" ? 24 : range === "30d" ? 30 : range === "90d" ? 90 : 28;
        const step = range === "24h" ? h : range === "30d" || range === "90d" ? 24 * h : 6 * h;
        const win = (kind: string, label: string, left: number, resetIn: number, runsOut: number | null = null) => {
          const span = kind === "session" ? 5 * h : 7 * 24 * h;
          const start = now + resetIn - span;
          const elapsed = Math.max(h * 0.2, now - start);
          const steps = 6;
          const samples: [number, number][] = Array.from({ length: steps + 1 }, (_, i) => {
            const frac = i / steps;
            const curve = Math.pow(frac, 0.85);
            const jitter = i === 0 || i === steps ? 0 : Math.sin(i * 2.1 + left) * 2.2;
            const val = Math.max(left, Math.min(100, 100 - (100 - left) * curve + jitter));
            return [start + elapsed * frac, +val.toFixed(1)];
          });
          return { kind, label, left, resetsAt: now + resetIn, runsOutAt: runsOut ? now + runsOut : null, samples };
        };
        const models = [
          { provider: "claude", model: "claude-opus-4-6", input: Math.round(1_420_000 * scale), output: Math.round(680_000 * scale), cacheRead: Math.round(24_800_000 * scale), cacheWrite: Math.round(3_150_000 * scale), cost: +(14.8 * scale).toFixed(2), priced: true },
          { provider: "codex", model: "gpt-5.4", input: Math.round(980_000 * scale), output: Math.round(410_000 * scale), cacheRead: Math.round(9_400_000 * scale), cacheWrite: Math.round(620_000 * scale), cost: +(6.35 * scale).toFixed(2), priced: true },
          { provider: "claude", model: "claude-sonnet-4-6", input: Math.round(540_000 * scale), output: Math.round(290_000 * scale), cacheRead: Math.round(6_100_000 * scale), cacheWrite: Math.round(780_000 * scale), cost: +(2.95 * scale).toFixed(2), priced: true },
          { provider: "opencode", model: "gemini-3-pro", input: Math.round(310_000 * scale), output: Math.round(145_000 * scale), cacheRead: Math.round(1_250_000 * scale), cacheWrite: 0, cost: +(0.9 * scale).toFixed(2), priced: true },
        ];
        const sum = (f: (x: (typeof models)[number]) => number) => models.reduce((a, x) => a + f(x), 0);
        const buckets = Array.from({ length: count }, (_, i) => {
          const end = now - (count - 1 - i) * step;
          const start = end - step;
          const wave = Math.max(0, Math.sin(i * 0.72 + 0.5) * 0.65 + 0.7 + ((i * 19) % 7) * 0.08);
          const claude = Math.round(1_150_000 * wave * (scale / (count / 28)));
          const codex = Math.round(420_000 * wave * (scale / (count / 28)));
          const opencode = i % 3 === 0 ? Math.round(120_000 * wave * (scale / (count / 28))) : 0;
          const tokens = claude + codex + opencode;
          return { start, end, tokens, cost: +((tokens / 2_000_000) * 0.95).toFixed(2), byProvider: { claude, codex, opencode } };
        });
        const claudeTot = models.filter((x) => x.provider === "claude");
        const codexTot = models.filter((x) => x.provider === "codex");
        const openTot = models.filter((x) => x.provider === "opencode");
        const tokOf = (arr: typeof models) => arr.reduce((a, x) => a + x.input + x.output + x.cacheRead + x.cacheWrite, 0);
        const costOf = (arr: typeof models) => +arr.reduce((a, x) => a + x.cost, 0).toFixed(2);
        return {
          t: "usage",
          id,
          now,
          ...(!legacy() && { autoSwitch: this.autoSwitch }),
          providers: [
            {
              id: "claude",
              name: "Claude Code",
              pooled: null,
              accounts: [
                { key: "claude", label: "Personal", at: now - 90_000, active: false, windows: [win("session", "5-hour", 0, 0.9 * h), win("week", "Weekly", 40, 52 * h)] },
                { key: "claude:work", label: "Work", at: now - 90_000, active: true, windows: [win("session", "5-hour", 62, 2.4 * h), win("week", "Weekly", 18, 52 * h, 30 * h)] },
                { key: "claude:side", label: "Side project", at: now - 4 * 60_000, active: false, windows: [win("session", "5-hour", 88, 3.6 * h), win("week", "Weekly", 92, 120 * h)] },
              ],
            },
            {
              id: "codex",
              name: "Codex",
              pooled: { at: now - 5 * 60_000, windows: [win("session", "5-hour", 88, 3.9 * h), win("week", "Weekly", 54, 96 * h)] },
              accounts: [
                { key: "codex", label: "Default", at: now - 5 * 60_000, active: true, windows: [win("session", "5-hour", 100, 4.5 * h), win("week", "Weekly", 71, 100 * h)] },
                { key: "codex:@studio/default", label: "me@studio.example", machine: "studio", at: now - 14 * 60_000, active: false, windows: [win("session", "5-hour", 76, 3.3 * h), win("week", "Weekly", 37, 92 * h)] },
              ],
            },
          ],
          tokens: {
            range,
            input: sum((x) => x.input),
            output: sum((x) => x.output),
            cacheRead: sum((x) => x.cacheRead),
            cacheWrite: sum((x) => x.cacheWrite),
            cost: +sum((x) => x.cost).toFixed(2),
            buckets,
            models,
            providers: [
              { id: "claude", name: "Claude Code", tokens: tokOf(claudeTot), cost: costOf(claudeTot) },
              { id: "codex", name: "Codex", tokens: tokOf(codexTot), cost: costOf(codexTot) },
              { id: "opencode", name: "OpenCode", tokens: tokOf(openTot), cost: costOf(openTot) },
            ],
          },
        };
      }
      case "machines.get":
        return { t: "machines", id, on: true, items: connectedMachines(this.server) };
      case "models.get": {
        const entry = PROVIDER_MODELS[msg.provider] ?? { models: [], defaultEfforts: [] };
        return {
          t: "models",
          id,
          provider: msg.provider,
          models: entry.models,
          defaultModel: entry.defaultModel ?? null,
          defaultEffort: entry.defaultEffort ?? null,
          defaultEfforts: entry.defaultEfforts ?? [],
        };
      }
      case "pane.new": {
        const ws = WORKSPACES.find((w) => w.id === msg.workspaceId);
        const provider = PROVIDERS.find((p) => p.id === msg.provider) ?? PROVIDERS[0];
        if (!ws) return { t: "ack", id, ok: false, error: "That workspace is gone." };
        const paneId = `p-new-${++this.n}`;
        const text = shownText(msg.text?.trim() ?? "", msg.files ?? []);
        const cat = PROVIDER_MODELS[provider.id];
        const chosenModel = cat?.models.find((m) => m.id === (msg.model ?? cat.defaultModel)) ?? cat?.models[0];
        const effort = msg.effort ?? cat?.defaultEffort ?? "default";
        const config =
          provider.id === "winfer" && chosenModel
            ? { model: chosenModel.id, label: chosenModel.name, effort, efforts: chosenModel.efforts.length ? chosenModel.efforts : LEVELS, mode: "Autopilot", yolo: true, cwd: `/Users/me/code/${ws.name}`, branch: "main" }
            : null;
        this.panes.push({
          id: paneId,
          workspaceId: ws.id,
          workspace: ws.name,
          title: text ? text.slice(0, 40) : ws.name,
          provider: provider.id,
          status: text ? "working" : "idle",
          message: null,
          updatedAt: Date.now(),
          request: null,
          reply: null,
          config,
        });
        this.threads[paneId] = [];
        this.apply(this.mirror());
        if (text) {
          this.push(paneId, { role: "user", text });
          this.finishLater(paneId, `Started on "${text.slice(0, 40)}". Done.`);
        }
        return { t: "ack", id, ok: true, paneId };
      }
      case "thread.get": {
        const reply: DesktopMsg = {
          t: "thread",
          id,
          paneId: msg.paneId,
          messages: [...(this.threads[msg.paneId] ?? [])],
          source: msg.paneId === "p-idle" ? "screen" : msg.paneId.startsWith("home-task-") ? "winfer" : "claude",
        };
        this.apply(reply);
        return reply;
      }
      case "media": {
        const label = "path" in msg ? msg.path.split("/").pop() : "attached";
        const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="320" height="200"><rect width="320" height="200" fill="#3d3566"/><text x="160" y="106" fill="#fff" font-family="sans-serif" font-size="18" text-anchor="middle">${label}</text></svg>`;
        return { t: "media", id, kind: "image", mime: "image/svg+xml", data: btoa(svg) };
      }
      case "upload":
        return { t: "ack", id, ok: true, received: msg.offset + Math.floor((msg.data.length * 3) / 4) };
      case "send":
        this.push(msg.paneId, { role: "user", text: [msg.text, ...(msg.files ?? []).map((f) => `@"/tmp/winfer-code/uploads/${f.key}/${f.name}"`)].filter(Boolean).join("\n") });
        this.update(msg.paneId, { status: "working", message: null, request: null });
        this.finishLater(msg.paneId, `Got it — "${msg.text.slice(0, 40)}". Done.`);
        return { t: "ack", id, ok: true };
      case "approve":
        this.update(msg.paneId, { status: "working", message: "Running…", request: null });
        this.finishLater(msg.paneId, "All 42 auth tests pass. The refactor is complete.");
        return { t: "ack", id, ok: true };
      case "decline":
        this.update(msg.paneId, { status: "needs-input", message: "Declined. What should I do instead?", request: null });
        return { t: "ack", id, ok: true };
      case "interrupt":
        this.update(msg.paneId, { status: "idle", message: "Interrupted", request: null });
        return { t: "ack", id, ok: true };
      case "bg.tail": {
        const tails: Record<string, string> = {
          "t-explore": "Read relay/src/index.ts\nGlob relay/**/*.ts\nGrep \"verifyToken\" in src/",
          "t-review": "Bash git diff --stat\nRead src/worker.ts",
          "t-dev": "⛅️ wrangler 4.40.0\nStarting local server...\n[wrangler] Ready on http://localhost:8787",
          "t-ci": "build (macos)  ✓\nbuild (linux)  ✓\nbuild (windows) running…",
        };
        return { t: "ack", id, ok: true, tail: tails[msg.taskId] ?? "" };
      }
      case "bg.stop": {
        const pane = this.panes.find((p) => p.id === msg.paneId);
        const bg = pane?.background ?? this.findOrchTask(msg.paneId)?.task.orchestratorState?.background;
        this.update(msg.paneId, { background: bg?.filter((t) => t.id !== msg.taskId) });
        return { t: "ack", id, ok: true };
      }
      case "thread.settle": {
        const bare = msg.key.replace(/^(task|pane):/, "");
        const home = this.panes.find((p) => p.tasks?.some((t) => t.id === bare));
        const task = msg.key.startsWith("task:") ? home?.tasks?.find((t) => t.id === bare) : undefined;
        if (!task) this.update(bare, { settled: msg.settled });
        else {
          task.settled = msg.settled;
          this.apply({ t: "status", pane: structuredClone(home!), silent: true });
        }
        return { t: "ack", id, ok: true };
      }
      case "pane.archive":
        this.update(msg.paneId, { archived: !msg.restore });
        return { t: "ack", id, ok: true };
      case "pane.close": {
        if (this.findOrchTask(msg.paneId)) {
          this.update(msg.paneId, { status: "idle", message: null, request: null });
          return { t: "ack", id, ok: true };
        }
        this.panes = this.panes.filter((p) => p.id !== msg.paneId);
        delete this.threads[msg.paneId];
        this.apply(this.mirror());
        return { t: "ack", id, ok: true };
      }
      case "choose": {
        const pane = this.panes.find((p) => p.id === msg.paneId);
        const req = pane?.request ?? this.findOrchTask(msg.paneId)?.task.orchestratorState?.request;
        const o = req?.options?.find((x) => x.n === msg.option);
        if (!o) return { t: "ack", id, ok: false, error: "That choice is no longer on screen." };
        const answer = msg.text ?? o.label;
        this.push(msg.paneId, { role: "user", text: answer });
        this.update(msg.paneId, { status: "working", message: `Going with ${answer.toLowerCase()}…`, request: null });
        this.finishLater(msg.paneId, `Got it — going with **${answer.toLowerCase()}**.`);
        return { t: "ack", id, ok: true };
      }
      case "config.get":
        return { t: "config", id, paneId: msg.paneId, models: MODELS };
      case "pane.set": {
        const pane = this.panes.find((p) => p.id === msg.paneId);
        const cfg = pane?.config ?? this.findOrchTask(msg.paneId)?.task.orchestratorState?.config;
        if (cfg && (msg.mode || msg.ultracode !== undefined) && !msg.model && !msg.effort) {
          const mode = MODES_DESKTOP.find((x) => x.id === msg.mode);
          this.update(msg.paneId, { config: { ...cfg, ...(mode && { mode: mode.label, modeId: mode.id, yolo: mode.id.startsWith("yolo") }), ...(msg.ultracode !== undefined && { ultracode: msg.ultracode }) } });
          return { t: "ack", id, ok: true };
        }
        const model = MODELS.find((m) => m.id === (msg.model ?? cfg?.model));
        if (!cfg || !model) return { t: "ack", id, ok: false, error: "That model isn't available." };
        const effort = msg.effort ?? (model.efforts.includes(cfg.effort) ? cfg.effort : "default");
        if (!model.efforts.includes(effort)) return { t: "ack", id, ok: false, error: "That model doesn't take that effort." };
        this.update(msg.paneId, { model: model.id, config: { ...cfg, model: model.id, label: model.name, effort, efforts: model.efforts } });
        return { t: "ack", id, ok: true };
      }
      case "push.subscribe":
      case "push.unsubscribe":
        return { t: "ack", id, ok: true };
    }
    if (legacy()) return { t: "error", id, error: `unknown request ${msg.t}` };
    switch (msg.t) {
      case "answer": {
        const pane = this.panes.find((p) => p.id === msg.paneId);
        const form = pane?.request?.form;
        if (!form || form.id !== msg.formId || msg.answers.length !== form.questions.length) return { t: "ack", id, ok: false, error: "That form is no longer open." };
        const said = form.questions.map((q, i) => `${q.header}: ${msg.answers[i] || "(skipped)"}`).join("\n");
        this.push(msg.paneId, { role: "user", text: said });
        this.update(msg.paneId, { status: "working", message: "Writing the migrations…", request: null });
        this.finishLater(msg.paneId, `Got it:\n\n${said}`);
        return { t: "ack", id, ok: true };
      }
      case "changes.get": {
        const files = msg.paneId === "p-ui" ? CHANGED : [];
        return { t: "changes", id, paneId: msg.paneId, branch: "task/ui-polish-tokens", base: "main", files, add: files.reduce((n, f) => n + f.add, 0), del: files.reduce((n, f) => n + f.del, 0) };
      }
      case "changes.diff":
        return { t: "diff", id, paneId: msg.paneId, path: msg.path, diff: DIFF.replaceAll("native/src/theme.rs", msg.path) };
      case "usage.set":
        this.autoSwitch = msg.autoSwitch;
        return { t: "ack", id, ok: true, value: msg.autoSwitch };
      case "push.prefs":
        Object.assign(this.pushPrefs, msg.prefs);
        return { t: "ack", id, ok: true, value: { ...this.pushPrefs } };
      case "cloud.call": {
        const r = this.cloud.handle(msg);
        return r.error ? { t: "ack", id, ok: false, error: r.error } : { t: "ack", id, ok: true, value: r.value };
      }
      case "transcripts.call": {
        if (msg.op === "thread") {
          const started = await this.request({ t: "pane.new", workspaceId: msg.workspaceId as string, text: msg.text as string });
          return { ...started, id } as DesktopMsg;
        }
        const r = this.said.handle(msg);
        return r.error ? { t: "ack", id, ok: false, error: r.error } : { t: "ack", id, ok: true, value: r.value };
      }
    }
    return { t: "error", id, error: `unknown request ${msg.t}` };
  }

  reconnect() {}
  close() {
    this.said.close();
  }
}
