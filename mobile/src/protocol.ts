// Types from docs/mobile/protocol.md (v1). Keep in sync with the spec.
export type AgentStatus = "idle" | "working" | "needs-input" | "done" | "error";

export interface RequestOption {
  /** Typing this number into the pane picks the option. */
  n: number;
  label: string;
  detail?: string;
}

export interface PaneRequest {
  kind: "approval" | "question";
  text: string;
  /** Numbered choices shown under the question, when the agent offers them. */
  options?: RequestOption[];
  /** Feature `form`: the whole form from `offset` on, answered at once with `answer`. */
  form?: Form;
  /** The server a chat wants to order or set up: `approve` has to name it. */
  order?: { id: string };
}

/** A form of questions (feature `form`): the phone steps through them and sends every answer at once. */
export interface Form {
  id: string;
  /** Questions answered before (on the desktop): not in `questions`. */
  offset: number;
  questions: FormQuestion[];
}
export interface FormQuestion {
  header: string;
  question: string;
  options: { label: string; detail?: string }[];
  multi: boolean;
}

/** Protocol extensions a machine answers (`welcome.features`); see "Features" in docs/mobile/protocol.md. */
export type Feature = "pr" | "mode" | "ultracode" | "start.worktree" | "start.files" | "form" | "plan" | "stats" | "changes" | "usage.accounts" | "push.prefs" | "transcripts" | "pictures" | "machines" | "cloud" | "settle";

/** Feature `machines`: a machine paired with the computer (or server) through WinferConnect. A server leaves out what follows `lastSeen`. */
export interface ConnectedMachine {
  id: string;
  name: string;
  server: boolean;
  online: boolean;
  /** `direct`: without the relay, but not on the same network (a VPN, say). */
  via: "lan" | "direct" | "relay" | null;
  rttMs: number | null;
  lastSeen: number | null;
  /** "macOS 26.1 · arm64" */
  system?: string | null;
  version?: string | null;
  /** The newer version it could get. */
  update?: string | null;
  /** Percent; like memory and disk only while it's online. */
  cpu?: number | null;
  /** Used and total bytes. */
  memory?: [number, number] | null;
  disk?: [number, number] | null;
  threads?: number;
  working?: number;
  waiting?: number;
}

/** Feature `transcripts`: something said, `at` ms after the start. */
export interface TranscriptSegment {
  at: number;
  text: string;
}
export type SummaryStyle = "smart" | "minutes" | "actions" | "brief";
export interface TranscriptItem {
  tid: string;
  name: string;
  started: number;
  durationMs: number;
  /** The computer is recording it. */
  live: boolean;
  /** Its summary is being written. */
  making: boolean;
  /** While a long one's parts are read for its summary: which, of how many. */
  part?: [number, number] | null;
  summarized: boolean;
}
export type CloudOp = "get" | "connect" | "disconnect" | "limit" | "offers" | "order" | "quote" | "setup" | "logins" | "wake" | "delete" | "folders" | "open" | "clone" | "key" | "pair";

/** A part of a server's setup; `took` in ms. */
export interface CloudStep {
  text: string;
  is: "done" | "now" | "failed" | "next";
  more: string | null;
  took: number | null;
}

/** A cloud server as its page on the computer shows it. */
export interface CloudServer {
  name: string;
  /** The provider's id of it: what's done to it names this, so that it can't hit another one of that name. */
  server: string | null;
  is: "making" | "failed" | "paused" | "off" | "ready" | "waking" | "deleting";
  words: string;
  why: string | null;
  /** The server exists (a failed setup may have left none). */
  there: boolean;
  place: string | null;
  size: string;
  /** "$40.00", "free", or empty when nobody knows. */
  price: string;
  free: boolean;
  billed: string | null;
  channel: "stable" | "nebula" | null;
  /** Why it's listed, for one that computer didn't make. */
  linked: string | null;
  ssh: string | null;
  setup: { id: string; steps: CloudStep[]; took: number; logins: string[]; os: string | null; update: boolean; ready: boolean } | null;
  /** `again`: the sign-ins can be sent again. */
  trouble: { text: string; again: string | null } | null;
  left: string | null;
  pauses: string | null;
  updates: string;
  /** The computer is connected to it now. */
  up: boolean;
  /** The phones paired with the server itself, by device id. */
  phones: string[];
  /** Why the last thing asked for from a phone failed. */
  failed: string | null;
  /** The question before it's deleted. */
  deletes: string;
}

export interface CloudProvider {
  id: string;
  name: string;
  connected: boolean;
  connecting: boolean;
  loading: boolean;
  problem: string | null;
  /** Secrets on the computer that look like this provider's key, by name. */
  secrets: string[];
  console: string;
  keyHint: string;
  limit: number;
  most: number;
  canLeave: boolean;
  /** The provider has answered before. */
  asked: boolean;
  error: string | null;
  image: string | null;
  hint: string;
  usually: string;
  servers: CloudServer[];
}
/** `cloud.call` `get`. `on`: WinferConnect is on there. */
export interface CloudData {
  on: boolean;
  /** Its WinferConnect id and those of the machines it's paired with: the phone lists linked computers as one. */
  id?: string;
  linked?: string[];
  providers: CloudProvider[];
  /** The server named in the request, also if it was never made: an order that failed. Null: there's none. */
  looked?: CloudServer | null;
}

export interface CloudSize {
  id: string;
  cores: number;
  memory: number;
  disk: number;
  arm: boolean;
  /** [a month, an hour] by place; no entry: not to be had there. */
  prices: Record<string, [number, number]>;
}
/** `cloud.call` `offers`: what can be ordered, with what's usual picked. */
export interface CloudOffers {
  name: string;
  size: string;
  place: string;
  problem: string | null;
  places: { id: string; label: string }[];
  sizes: CloudSize[];
  currency: string;
  taxed: boolean;
  pauses: "never" | "choice" | "always";
  /** When it pauses: on a paid plan, on the free one. */
  pausing: [string, string];
  systems: { channel: "stable" | "nebula"; version: string | null; noImage: boolean }[];
  channel: "stable" | "nebula" | null;
  made: string;
  billed: [string, string];
  /** The sign-ins it gets. */
  logins: string[];
}

/** `transcripts.call` `list` (and `start`, `stop`). `cant`: why the computer can't record. */
export interface TranscriptList {
  items: TranscriptItem[];
  recording: { tid: string; stopping: boolean; held?: string | null } | null;
  cant?: string | null;
}
/** `transcripts.call` `get`: paragraphs from number `from` on; `next`: where the rest starts. */
export interface TranscriptData extends TranscriptItem {
  from: number;
  paragraphs: TranscriptSegment[];
  next: number | null;
  summary: { style: SummaryStyle; text: string } | null;
  actions: string[];
  failed?: string | null;
}

/** Feature `pr`: the pull request of the thread's branch. */
export interface PullRequest {
  number: number;
  title: string;
  url: string;
  state: "open" | "draft" | "merged" | "closed";
  checks: "passed" | "running" | "failed" | null;
}

/** Feature `plan`: one item of the agent's plan. */
export interface PlanItem {
  text: string;
  status: "pending" | "in_progress" | "completed" | string;
}

/** Feature `stats`: the running or last turn's tokens and speed. */
export interface TurnStats {
  in: number;
  out: number;
  /** Percent of the input read from the cache. */
  cached: number;
  tps: number | null;
  ms: number | null;
  live: boolean;
}

/** Feature `changes`: a thread's changed files. */
export interface ChangedFile {
  path: string;
  kind: "M" | "A" | "D";
  add: number;
  del: number;
  binary?: boolean;
}
export interface Changes {
  paneId: string;
  branch: string | null;
  base: string | null;
  files: ChangedFile[];
  add: number;
  del: number;
}

export interface ModeOption {
  id: string;
  label: string;
  hint: string;
}

/** "Type something." / "Other" rows open a text field instead of answering. */
export const isFreeText = (o: RequestOption) => /^(type something|something else|other|custom|write (your own|my own))\b/i.test(o.label.trim());

/** A winfer code agent's model and reasoning effort (other agents don't send it). */
export interface PaneConfig {
  /** The model's spec, as `ModelOption.id`. */
  model: string;
  /** The model's display name. */
  label: string;
  effort: string;
  /** The levels the current model takes, "default" first. */
  efforts: string[];
  /** The chat's permission mode ("Autopilot", "Ask"…; older desktops say "Yolo"), and whether it runs without asking (wire name `yolo`, kept). */
  mode?: string;
  yolo?: boolean;
  cwd?: string | null;
  branch?: string | null;
  /** Feature `mode`: the mode's id (for `pane.set {mode}`) and the modes the chat offers. */
  modeId?: string;
  modes?: ModeOption[];
  /** Feature `ultracode`: on, and whether the model takes it. */
  ultracode?: boolean;
  ultracodeOk?: boolean;
}

/** The desktop's color theme (winfer's themes.json entry), so the phone matches it. */
export interface Theme {
  id: string;
  mode: "dark" | "light";
  ui: Record<string, string>;
}

export interface ModelOption {
  id: string;
  name: string;
  detail?: string;
  efforts: string[];
}

export interface Pane {
  id: string;
  title: string;
  workspace: string;
  /** Older desktops don't send these. */
  workspaceId?: string;
  /** Put aside in the desktop's archive (still running). */
  archived?: boolean;
  /** Went quiet and was settled, by itself or by the user, and is not working or asking now. Older desktops don't send it. */
  settled?: boolean;
  /** Phone-side, with several paired machines: whose pane this is. */
  machine?: string;
  machineName?: string;
  provider: string | null;
  /** The model spec it runs on now, for its logo; older desktops don't send it. */
  model?: string | null;
  status: AgentStatus;
  message: string | null;
  updatedAt: number;
  request: PaneRequest | null;
  reply: string | null;
  config?: PaneConfig | null;
  /** Subagents and background shells still running, as the desktop's pane header shows them. Older desktops don't send it. */
  background?: BgItem[];
  /**
   * Home's orchestrator (the desktop's chat above every workspace), not a workspace's agent. Its `request`
   * can also be a task orchestrator's question (the text starts with the task); answers go to this pane.
   */
  home?: boolean;
  /** Home's tasks, as the desktop's Home panel lists them (on the Home pane only). Older desktops don't send it. */
  tasks?: HomeTask[];
  /** Feature `pr`: the thread's pull request. */
  pr?: PullRequest | null;
  /** Feature `plan`: the agent's plan. */
  plan?: PlanItem[] | null;
  /** Feature `stats`: the turn's tokens and speed. */
  stats?: TurnStats | null;
  /** The thread's branch (its worktree's) and the folder's checked-out branch otherwise. */
  branch?: string | null;
  head?: string | null;
  /** The folder it works in, and its worktree's: what file links in its text start from. */
  cwd?: string | null;
  worktreePath?: string | null;
}

export type TaskStage = "planning" | "running" | "checking" | "needs-you" | "ready" | "merged" | "failed" | "cancelled";

export interface TaskOrchestratorState {
  status: AgentStatus;
  message: string | null;
  request: PaneRequest | null;
  reply: string | null;
  config?: PaneConfig | null;
  background?: BgItem[];
  updatedAt?: number;
}

export interface HomeTask {
  id: string;
  number: number;
  goal: string;
  /** Short title smart naming gave it, when set. Older desktops don't send it. */
  name?: string;
  stage: TaskStage;
  /** As the desktop names it: "api", or "mac-mini/web" on another machine. */
  workspace: string;
  /** This desktop's workspace id (light and fork tasks). Older desktops don't send it. */
  workspaceId?: string;
  summary: string;
  /** One agent or a few, its own orchestrator, or running on another machine. */
  mode: "light" | "fork" | "remote";
  /** Its agent panes on the desktop. */
  panes: string[];
  /** A forked task's orchestrator pane id (e.g. `home-task-<id>`). Older desktops don't send it. */
  orchestrator?: string | null;
  /** Live state of a forked task's orchestrator. Older desktops don't send it. */
  orchestratorState?: TaskOrchestratorState | null;
  /** A remote task's machine (the desktop's name for it) and its orchestrator's pane id there. */
  machine: string | null;
  remotePane: string | null;
  updatedAt: number;
  /** Went quiet and was settled, by itself or by the user. Older desktops don't send it. */
  settled?: boolean;
}

/** A running subagent (`kind: "agent"`) or background shell of a pane. */
export interface BgItem {
  id: string;
  kind: "agent" | "shell";
  title: string;
  /** "Explore · Haiku 4.5", or "shell". */
  label: string;
  /** Its latest line of output or call, or what it was started for. */
  detail: string | null;
  startedAt: number;
}

/** A `visualize` report, normalised by the desktop (`viz::Report::to_json`). */
export interface Report {
  title: string | null;
  subtitle: string | null;
  blocks: ReportBlock[];
}

export interface Series {
  name: string;
  values: number[];
}

export type ReportBlock = { title: string | null; caption: string | null; span: number | "full" | null } & (
  | { type: "stats"; items: { label: string; value: string; delta: string | null; note: string | null }[] }
  | { type: "bar"; labels: string[]; series: Series[]; horizontal: boolean; stacked: boolean; unit: string | null }
  | { type: "line"; labels: string[]; series: Series[]; area: boolean; unit: string | null }
  | { type: "pie"; slices: { label: string; value: number }[]; ring: boolean; center: { value: string; label: string } | null; unit: string | null }
  | { type: "table"; columns: { label: string; align: "left" | "right" | "center" }[]; rows: string[][] }
  | { type: "progress"; items: { label: string; value: number; max: number }[] }
  | { type: "text"; markdown: string }
);

/** What a `show_image` / `show_html` row says about its content (`media` in the protocol doc). */
export type MediaMarker = { kind: "image"; caption?: string | null; alt?: string | null } | { kind: "html"; title?: string | null; height?: number | null };

/** A `media` reply: the picture (base64, a size that fits one frame) or the themed page. */
export type MediaData = { kind: "image"; mime: string; data: string } | { kind: "html"; html: string; title?: string | null; height?: number | null };

export interface Message {
  id: string;
  /** "thinking": a text-less marker ending the thread while the agent reasons; never shown. */
  role: "user" | "assistant" | "tool" | "thinking" | "bg" | "notice";
  text: string;
  tool?: string;
  /** Short human-readable tool description (e.g. Bash/Agent `description`), used in compact rows. */
  desc?: string | null;
  ts: number | null;
  /** Tool completion timestamp (ms epoch), when known. Your messages: when their turn ended. */
  ended?: number | null;
  /** Your messages: part of the turn that is still running. */
  live?: boolean;
  /** Tools: whether the call is still running, when the session says. */
  state?: "running" | "done" | "failed";
  /** Tools: a background shell or subagent, which keeps running after its call returns. */
  background?: boolean;
  /** Tools: the chart, table or tiles a `visualize` call made; shown instead of the tool row. */
  report?: Report;
  /** Tools: a finished `show_image` / `show_html` call; the phone fetches its picture or page with a `media` request. */
  media?: MediaMarker;
  /** Your messages (feature `pictures`): the pictures attached to it, by position (no name: pasted). */
  images?: { name: string | null }[];
  /** "bg": a finished background task: `text` is its one-line summary, `detail` its command and output. */
  detail?: string;
  /** "notice": what the session note is about (context compaction, or a move to another account at a usage limit). */
  kind?: "compact" | "microcompact" | "account" | "event";
  /** "notice" of kind "event": one of Home's app events (an agent finished, a task's report…); `detail` holds its question, error or report. */
  event?: "finished" | "needs-input" | "error" | "report" | "bg" | "prompt" | "info";
}

/** One plan limit (5-hour, weekly…): `left` is the percent still available. */
export interface UsageWindow {
  kind: string;
  label: string;
  left: number;
  resetsAt: number | null;
  /** When the current pace would use it all up, if before the reset. */
  runsOutAt: number | null;
  /** Historical `[timestampMs, leftPercent]` samples within this window. */
  samples?: [number, number][];
}

export interface UsageAccount {
  key: string;
  label: string;
  at: number;
  windows: UsageWindow[];
  /** Feature `usage.accounts`: the account new sessions use. */
  active?: boolean;
  /** The paired machines this account is on, when the desktop itself isn't signed in to it. */
  machine?: string;
}

/** An agent's plan limits: `pooled` (several accounts combined) and each account's. */
export interface UsageProvider {
  id: string;
  name: string;
  accounts: UsageAccount[];
  pooled: { at: number; windows: UsageWindow[] } | null;
}

export type UsageRange = "24h" | "7d" | "30d" | "90d";

export interface UsageTokenBucket {
  start: number;
  end: number;
  tokens: number;
  cost: number;
  byProvider: Record<string, number>;
}

export interface UsageModelTotal {
  provider: string;
  model: string;
  input: number;
  output: number;
  cacheRead: number;
  cacheWrite: number;
  cost: number;
  priced: boolean;
}

export interface UsageTokens {
  range: UsageRange;
  input: number;
  output: number;
  cacheRead: number;
  cacheWrite: number;
  cost: number;
  buckets: UsageTokenBucket[];
  models: UsageModelTotal[];
  providers: { id: string; name: string; tokens: number; cost: number }[];
}

/** A desktop workspace, in sidebar order. */
export interface Workspace {
  id: string;
  name: string;
  /** Open on the desktop right now. */
  active: boolean;
  /** Phone-side, with several paired machines: whose workspace this is. */
  machine?: string;
  machineName?: string;
}

/** An agent installed on the desktop. */
export interface Provider {
  id: string;
  name: string;
}

/** A file the phone uploaded to the pane's machine, as `send` and `pane.new` name it. */
export interface UploadedFile {
  key: string;
  name: string;
}

export type ThreadSource = "claude" | "codex" | "opencode" | "winfer" | "screen";

export type PhoneMsg =
  | { t: "hello"; device: string; ua: string }
  | { t: "panes.get" }
  | { t: "thread.get"; paneId: string; limit?: number }
  | { t: "send"; paneId: string; text: string; files?: UploadedFile[] }
  // A chunk of a file to attach (upload.ts); `send` or `pane.new` then names it in `files`. The
  // pane or project only says which machine it goes to.
  | ({ t: "upload"; key: string; name: string; offset: number; size: number; data: string; last: boolean } & ({ paneId: string } | { workspaceId: string }))
  /** `order`: the id of the `request.order` that was on screen. */
  | { t: "approve" | "decline"; paneId: string; order?: string }
  | { t: "interrupt"; paneId: string }
  | { t: "choose"; paneId: string; option: number; text?: string }
  | { t: "config.get"; paneId: string }
  | { t: "models.get"; provider: string }
  | { t: "machines.get" }
  // Feature `cloud`: the computer's cloud servers (Settings → Integrations there).
  | ({ t: "cloud.call"; op: CloudOp; provider?: string; name?: string } & Record<string, unknown>)
  | { t: "usage.get"; range?: UsageRange }
  | { t: "pane.set"; paneId: string; model?: string; effort?: string; mode?: string; ultracode?: boolean }
  | { t: "pane.new"; workspaceId: string; provider?: string; text?: string; model?: string; effort?: string; mode?: string; worktree?: boolean; files?: UploadedFile[] }
  // Features `form`, `changes`, `usage.accounts`, `push.prefs`.
  | { t: "answer"; paneId: string; formId: string; answers: string[] }
  // A `show_image` / `show_html` row's content: `toolId` is the row's id, `vars` the phone's theme as [name, value].
  | { t: "media"; paneId: string; toolId: string; vars: [string, string][]; dark: boolean }
  // Feature `pictures`: a file one of the thread's messages names, or a message's `images[image]`.
  | { t: "media"; paneId: string; path: string }
  | { t: "media"; paneId: string; toolId: string; image: number }
  | { t: "changes.get"; paneId: string }
  | { t: "changes.diff"; paneId: string; path: string }
  | { t: "usage.set"; autoSwitch: boolean }
  | { t: "push.prefs"; prefs: Record<string, boolean> }
  | ({ t: "transcripts.call"; op: "list" | "get" | "start" | "stop" | "summarize" | "rename" | "delete" | "thread" | "add" } & Record<string, unknown>)
  | { t: "pane.archive"; paneId: string; restore?: boolean }
  // Feature `settle`: a thread by its key, `pane:<id>` or `task:<id>`.
  | { t: "thread.settle"; key: string; settled: boolean }
  | { t: "pane.close"; paneId: string }
  | { t: "bg.stop"; paneId: string; taskId: string }
  /** The end of a running task's output, in the ack's `tail`. */
  | { t: "bg.tail"; paneId: string; taskId: string }
  | { t: "push.subscribe"; subscription: PushSubscriptionJSON }
  | { t: "push.unsubscribe" }
  // The side panel (see "Side panel" in docs/mobile/protocol.md).
  | { t: "panel.get"; workspaceId: string }
  | { t: "panel.frameDone"; seq: number; feed?: "browser" | "android" }
  | { t: "term.attach" | "term.resize"; paneId: string; cols: number; rows: number }
  | { t: "term.in"; paneId: string; data: string }
  | { t: "term.detach"; paneId: string }
  | ({ t: "browser.call"; op: BrowserOp; workspaceId: string } & Record<string, unknown>)
  // `workspaceId` (optional, ignored by the desktop) picks the machine when several are paired.
  | ({ t: "android.call"; op: AndroidOp; workspaceId?: string } & Record<string, unknown>)
  | ({ t: "files.call"; op: FilesOp } & Record<string, unknown>);

export type BrowserOp = "state" | "tabs" | "install" | "select" | "watch" | "unwatch" | "input" | "newTab" | "closeTab" | "navigate" | "history";
export type AndroidOp = "state" | "watch" | "unwatch" | "select" | "startAvd" | "startSim" | "touch" | "scroll" | "key" | "text";
export type FilesOp = "docs" | "list" | "read" | "write" | "comment" | "open" | "close" | "download_stat" | "download_chunk";

/** `panel.get`: a workspace's terminals (its side terminal first, then its terminal panes). */
export interface PanelInfo {
  workspaceId: string;
  name: string;
  root: string;
  terminals: { id: string; title: string; provider: string; side: boolean; running: boolean }[];
}

export interface BrowserTab {
  id: string;
  url: string;
  title: string;
  /** A small data URL, or "". */
  favicon: string;
}

export interface BrowserState {
  workspaceId: string;
  /** The workspace's browser is up (its tabs are known). */
  ready: boolean;
  needsInstall: boolean;
  installing: boolean;
  error: string | null;
  tabs: BrowserTab[];
  active: string | null;
  /** The machine's other workspaces with tabs (the desktop shows them all in Overview); older desktops omit it. */
  others?: WorkspaceTabs[];
}

/** A workspace's browser tabs (`browser.call` `tabs` answers `{all: WorkspaceTabs[]}`, every workspace with tabs). */
export interface WorkspaceTabs {
  workspaceId: string;
  name: string;
  tabs: BrowserTab[];
  active: string | null;
}

export interface AndroidDevice {
  serial: string;
  state: string;
  model?: string;
  emulator?: boolean;
}

export interface IosSimulator {
  udid: string;
  name: string;
  runtime?: string;
  booted: boolean;
}

/** The devices mirror: Android devices and emulators, and (a Mac's) iOS Simulators. */
export interface AndroidState {
  loaded: boolean;
  adb: boolean | null;
  devices: AndroidDevice[] | null;
  avds: string[] | null;
  /** A Mac desktop's simulators; absent from older desktops, null until listed (or not a Mac). */
  ios?: { simctl: boolean; devices: IosSimulator[] } | null;
  /** The mirrored device: an adb serial or a simulator's udid. */
  current: string | null;
  starting: string | null;
  error: string | null;
  /** `input` false: a simulator that only shows (nothing on the Mac can tap or type). */
  mirror: { serial: string; mode: "scrcpy" | "stream" | "live" | "screenshots"; error: string | null; showing: boolean; live: boolean; input?: boolean } | null;
}

export interface FileEntry {
  name: string;
  dir: boolean;
  size: number;
  /** Last change (ms since the epoch); older desktops leave it out. */
  modified?: number | null;
}

/** `files.call` `download_stat`: what a download is before its bytes come. */
export interface DownloadStat {
  name: string;
  size: number;
  mime: string;
  modified?: number | null;
}

/** `files.call` `download_chunk` (`offset`, `len` ≤ 256 KB): standard base64 bytes from `offset`. */
export interface DownloadChunk {
  data: string;
  offset: number;
  size: number;
  eof: boolean;
}

/** `readOnly`: a paired machine's file (the phone can't edit those). */
export type FileData = (
  | { path: string; kind: "text" | "markdown"; text: string; size: number; modified: number }
  | { path: string; kind: "image"; mime: string; data: string; size: number; modified: number }
  | { path: string; kind: "binary" | "large"; size: number; modified: number }
) & { readOnly?: boolean };

/** Streamed to the phone (no `id`): terminal output and panel frames. */
export type StreamMsg =
  | { t: "term.snapshot"; paneId: string; data: string; chat?: boolean; provider?: string }
  | { t: "term.out"; paneId: string; data: string }
  | { t: "term.exit"; paneId: string; code: number; gone?: boolean }
  | { t: "term.reclaim"; paneId: string }
  | { t: "panel.frame"; feed: "browser" | "android"; seq: number; data: string; width: number; height: number; workspaceId?: string; tab?: string; mime?: string }
  | { t: "panel.error"; feed: "browser" | "android"; error: string; workspaceId?: string; tab?: string };

export type DesktopMsg =
  | { t: "welcome"; id?: string; desktop: string; version: string; vapidPublicKey: string; server?: boolean; features?: string[]; caps?: string[]; pushCategories?: string[]; pushPrefs?: Record<string, boolean> | null }
  | { t: "panes"; id?: string; panes: Pane[]; workspaces?: Workspace[]; providers?: Provider[]; defaultProvider?: string; theme?: Theme; compactTools?: boolean; showBgNotes?: boolean }
  | { t: "status"; pane: Pane; silent?: boolean }
  | { t: "thread"; id?: string; paneId: string; messages: Message[]; source: ThreadSource }
  | { t: "config"; id?: string; paneId: string; models: ModelOption[] }
  | { t: "models"; id?: string; provider: string; models: ModelOption[]; defaultModel?: string | null; defaultEffort?: string | null; defaultEfforts?: string[] }
  | { t: "usage"; id?: string; providers: UsageProvider[]; tokens?: UsageTokens | null; now: number; autoSwitch?: boolean }
  | ({ t: "changes"; id?: string } & Changes)
  /** `on`: WinferConnect is switched on there. */
  | { t: "machines"; id?: string; on: boolean; items: ConnectedMachine[] }
  | ({ t: "media"; id?: string } & MediaData)
  | { t: "diff"; id?: string; paneId: string; path: string; diff: string; cut?: boolean }
  | { t: "ack"; id: string; ok: boolean; error?: string; paneId?: string; value?: unknown; received?: number; tail?: string }
  | { t: "error"; id?: string; error: string }
  // Something about the transcripts changed (`tid`: the one being recorded).
  | { t: "transcripts"; tid: string | null }
  | StreamMsg;

export interface Presence {
  t: "presence";
  desktop: boolean;
  phones: number;
  /** The relay passes binary frames on. */
  bin?: boolean;
}

/** Inbox order: what needs you first. */
const RANK: Record<AgentStatus, number> = { "needs-input": 0, error: 1, done: 2, working: 3, idle: 4 };

export function sortPanes(panes: Pane[]): Pane[] {
  return [...panes].sort((a, b) => RANK[a.status] - RANK[b.status] || b.updatedAt - a.updatedAt);
}
