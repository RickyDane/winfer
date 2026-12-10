import {
  ArrowDown, ArrowUp, Bell, Bot, Brain, Bug, Check, ChevronDown, ChevronLeft, ChevronRight, CircleAlert, CircleDashed, CircleQuestionMark, Compass, Copy, Ellipsis,
  FilePen, FileText, Gauge, FlaskConical, Folder, FolderSearch, Globe, GitBranch, Hand, Info, Laptop, Lightbulb, Link, Minus, Pencil, Plus, RefreshCw, Search, Settings,
  Paperclip, ShieldQuestionMark, Sparkles, Square, SquareTerminal, Wrench, X, Zap,
  PanelRight, Smartphone, ArrowLeft, ArrowRight, Keyboard, House, Layers, Power, Delete, CornerDownLeft, Image, ExternalLink, MessageSquare, MessagesSquare, Save, Eye, Code,
  Download, FileCode, FileImage, FileArchive, FileVideo, FileAudio, FileSpreadsheet, FileJson, FileTerminal, ArrowUpDown, EyeOff, FolderGit2,
} from "lucide-react";
import type { ClientState } from "../client";
// Official marks, shared with the desktop's ProviderIcon.
import { PROVIDER_LOGOS } from "../../../src/features/providers/logos";
import type { AgentStatus } from "../protocol";

export const STATUS_LABEL: Record<AgentStatus, string> = {
  "needs-input": "Needs you",
  error: "Error",
  done: "Done",
  working: "Working",
  idle: "Idle",
};

// The desktop's icon set (lucide), by the names the screens use.
const ICONS = {
  back: ChevronLeft,
  gear: Settings,
  send: ArrowUp,
  stop: Square,
  refresh: RefreshCw,
  plus: Plus,
  check: Check,
  x: X,
  attach: Paperclip,
  chevron: ChevronDown,
  right: ChevronRight,
  down: ArrowDown,
  terminal: SquareTerminal,
  file: FileText,
  pencil: Pencil,
  edit: FilePen,
  search: Search,
  folderSearch: FolderSearch,
  globe: Globe,
  sparkle: Sparkles,
  bolt: Zap,
  copy: Copy,
  bell: Bell,
  shield: ShieldQuestionMark,
  laptop: Laptop,
  link: Link,
  question: CircleQuestionMark,
  folder: Folder,
  minus: Minus,
  hand: Hand,
  compass: Compass,
  bug: Bug,
  flask: FlaskConical,
  bulb: Lightbulb,
  branch: GitBranch,
  more: Ellipsis,
  info: Info,
  alert: CircleAlert,
  bot: Bot,
  wrench: Wrench,
  brain: Brain,
  dashed: CircleDashed,
  gauge: Gauge,
  panel: PanelRight,
  phone: Smartphone,
  left: ArrowLeft,
  forward: ArrowRight,
  keyboard: Keyboard,
  home: House,
  layers: Layers,
  power: Power,
  del: Delete,
  enter: CornerDownLeft,
  image: Image,
  open: ExternalLink,
  comment: MessageSquare,
  messages: MessagesSquare,
  save: Save,
  eye: Eye,
  code: Code,
  download: Download,
  fileCode: FileCode,
  fileImage: FileImage,
  fileArchive: FileArchive,
  fileVideo: FileVideo,
  fileAudio: FileAudio,
  fileSheet: FileSpreadsheet,
  fileJson: FileJson,
  fileShell: FileTerminal,
  sort: ArrowUpDown,
  eyeOff: EyeOff,
  folderGit: FolderGit2,
} as const;
export type IconName = keyof typeof ICONS;

export function Icon({ name, size = 20, className }: { name: IconName; size?: number; className?: string }) {
  const C = ICONS[name];
  return <C className={className} size={size} strokeWidth={2} aria-hidden />;
}

/** `mark`: the logo's color on the neutral avatar tile. */
type Brand = { name: string; mark: string };
const PROVIDERS: Record<string, Brand> = {
  claude: { name: "Claude Code", mark: "#d97757" },
  codex: { name: "Codex", mark: "#e6e6ea" },
  opencode: { name: "OpenCode", mark: "#f5b544" },
  winfer: { name: "winfer code", mark: "#6d7cff" },
  pi: { name: "pi", mark: "#7ee787" },
  agy: { name: "Antigravity", mark: "#4f8cff" },
  grok: { name: "Grok", mark: "#e6e6ea" },
  cursor: { name: "Cursor", mark: "#c9c9ff" },
};
export const providerInfo = (p: string | null): Brand | null => (p ? (PROVIDERS[p] ?? { name: p, mark: "#9a9aa3" }) : null);

export function ProviderMark({ provider, size = 20 }: { provider: string | null; size?: number }) {
  const d = provider ? PROVIDER_LOGOS[provider] : undefined;
  if (!d) return provider ? <span className="mark-letter">{provider[0].toUpperCase()}</span> : <Icon name="terminal" size={size} />;
  return (
    <svg viewBox="0 0 24 24" width={size} height={size} fill="currentColor" fillRule="evenodd" clipRule="evenodd" aria-hidden>
      <path d={d} />
    </svg>
  );
}

export type Link = "online" | "away" | "connecting" | "offline";
export function linkState(state: ClientState): Link {
  if (state.socket === "open" && state.desktopOnline) return "online";
  if (state.socket === "open" && state.desktopOnline === false) return "away";
  if (state.socket === "connecting" || state.desktopOnline === null) return "connecting";
  return "offline";
}

/** Drop a repeated tool name ("Bash pnpm test" → "pnpm test"). */
export const toolText = (tool: string | undefined, text: string) =>
  tool && text.toLowerCase().startsWith(`${tool.toLowerCase()} `) ? text.slice(tool.length + 1) : text;
