import {
  Activity, Archive, ArrowDown, ArrowLeft, ArrowRight, ArrowUp, Bell, Bot, Brain, Camera, ChartColumn, Check, ChevronDown, ChevronRight, ChevronsRight,
  CircleAlert, ClipboardPaste, Clock, Code, Copy, Diff, Download, Ellipsis, Eye, EyeOff, FileText, Flashlight, Folder, FolderGit2, GitBranch, GitMerge, GitPullRequest,
  GitPullRequestDraft, Globe, Hand, House, Image, Info, Keyboard, Laptop, Layers, LayoutGrid, Link, ListChecks, ListFilter, Lock, Map as MapIcon, MessageCircleQuestionMark,
  MessageSquare, Mic, Monitor, Moon, Pencil, Pin, Plus, Power, QrCode, RefreshCw, RotateCw, Search, Server, Settings, Share, SlidersHorizontal, Smartphone, Sparkles,
  Square, SquareTerminal, Star, Trash, WifiOff, X, Zap, Paperclip, Delete, CornerDownLeft, ExternalLink, Save, FileCode, FileImage, FileArchive, FileVideo, FileAudio,
  FileSpreadsheet, FileJson, FileTerminal, ArrowUpDown, Minus, Wrench, FolderSearch, FilePen, MessageSquareText, Cloud, KeyRound, ShoppingCart, Tag, type LucideIcon,
} from "lucide-react";
import type { CSSProperties } from "react";
import { PROVIDER_LOGOS } from "../../../src/features/providers/logos";

/** The mockup's icon names (mockups/mobile-pwa/_src/icons.svg), drawn with lucide. */
const SET = {
  home: House, search: Search, plus: Plus, filter: ListFilter, grid: LayoutGrid, layers: Layers, download: Download, wt: FolderGit2, star: Star,
  "m-ask": MessageCircleQuestionMark, "m-edit": Pencil, "m-plan": MapIcon, "m-yolo": ChevronsRight, pr: GitPullRequest, prd: GitPullRequestDraft, merge: GitMerge,
  chev: ChevronDown, right: ChevronRight, back: ArrowLeft, fwd: ChevronRight, left: ArrowLeft, forward: ArrowRight, clock: Clock, gear: Settings, bell: Bell, diff: Diff,
  spark: Sparkles, list: ListChecks, mic: Mic, up: ArrowUp, down: ArrowDown, bolt: Zap, term: SquareTerminal, agent: Bot, bot: Bot, folder: Folder, branch: GitBranch,
  more: Ellipsis, x: X, archive: Archive, check: Check, globe: Globe, file: FileText, reload: RotateCw, sliders: SlidersHorizontal, chart: ChartColumn, moon: Moon,
  activity: Activity, smartphone: Smartphone, link: Link, ext: Share, trash: Trash, info: Info, alert: CircleAlert, lock: Lock, copy: Copy, kbd: Keyboard, server: Server,
  laptop: Laptop, monitor: Monitor, refresh: RefreshCw, eye: Eye, eyeOff: EyeOff, brain: Brain, qr: QrCode, camera: Camera, image: Image, stop: Square, wifioff: WifiOff,
  paste: ClipboardPaste, msg: MessageSquare, msgText: MessageSquareText, pin: Pin, hand: Hand, power: Power, code: Code, torch: Flashlight, attach: Paperclip, del: Delete,
  enter: CornerDownLeft, open: ExternalLink, save: Save, edit: FilePen, pencil: Pencil, minus: Minus, wrench: Wrench, folderSearch: FolderSearch,
  fileCode: FileCode, fileImage: FileImage, fileArchive: FileArchive, fileVideo: FileVideo, fileAudio: FileAudio, fileSheet: FileSpreadsheet, fileJson: FileJson,
  fileShell: FileTerminal, sort: ArrowUpDown, cloud: Cloud, key: KeyRound, cart: ShoppingCart, tag: Tag,
} satisfies Record<string, LucideIcon>;
export type IconId = keyof typeof SET;

const SIZE = { xs: 13, s: 16, md: 18, lg: 22, xl: 28 } as const;

/** A plain line icon (no tile), 18px by default like the mockup's `.ico`. */
export function I({ n, s = "md", px, className, style }: { n: IconId; s?: keyof typeof SIZE; px?: number; className?: string; style?: CSSProperties }) {
  const C = SET[n];
  const size = px ?? SIZE[s];
  return <C className={`ico${className ? ` ${className}` : ""}`} width={size} height={size} strokeWidth={1.6} style={style} aria-hidden />;
}

/** The agent's official mark in its brand colour (claude orange, codex ink, gemini blue, winfer accent). */
export function PMark({ p, px = 18, className }: { p: string | null | undefined; px?: number; className?: string }) {
  const d = p ? PROVIDER_LOGOS[p] : undefined;
  const cls = `pv-mark ${p ?? ""}${className ? ` ${className}` : ""}`;
  if (!d)
    return p ? (
      <span className={cls} style={{ width: px, height: px, fontSize: px * 0.62, fontWeight: 600 }} aria-hidden>
        {p[0].toUpperCase()}
      </span>
    ) : (
      <I n="term" px={px} />
    );
  return (
    <span className={cls} aria-hidden>
      <svg viewBox="0 0 24 24" width={px} height={px} fill="currentColor" fillRule="evenodd" clipRule="evenodd">
        <path d={d} />
      </svg>
    </span>
  );
}

/** The mockup's thin spinning ring (`.sti.run`). */
export const Spin = ({ px = 14 }: { px?: number }) => (
  <svg className="sti run" viewBox="0 0 16 16" width={px} height={px} aria-hidden>
    <circle cx="8" cy="8" r="6" className="t" />
    <path d="M8 2a6 6 0 0 1 6 6" className="a" />
  </svg>
);

/** Reasoning effort as five rising bars, `n` of them filled. */
export const ESig = ({ n }: { n: number }) => (
  <span className="esig" aria-hidden>
    {[4, 6, 8, 11, 14].map((h, i) => (
      <i key={i} className={i < n ? "f" : ""} style={{ height: h }} />
    ))}
  </span>
);
