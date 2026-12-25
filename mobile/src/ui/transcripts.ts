// Transcripts' pure parts: times, the kinds of summary, joining pages.
import type { SummaryStyle, TranscriptData } from "../protocol";

/** The desktop's kinds, in its order. */
export const STYLES: { id: SummaryStyle; label: string; hint: string }[] = [
  { id: "smart", label: "Smart summary", hint: "Finds out what it was and sums it up fittingly" },
  { id: "minutes", label: "Meeting minutes", hint: "Topics, decisions and open questions" },
  { id: "actions", label: "Decisions and action items", hint: "Only what was decided and what's to do" },
  { id: "brief", label: "Brief for a coding agent", hint: "A task description from what was said" },
];

/** 0:07, 12:30, 1:02:03 */
export function clock(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  const two = (n: number) => String(n).padStart(2, "0");
  return s >= 3600 ? `${Math.floor(s / 3600)}:${two(Math.floor(s / 60) % 60)}:${two(s % 60)}` : `${Math.floor(s / 60)}:${two(s % 60)}`;
}

export function whenText(ms: number, now = Date.now()): string {
  const d = new Date(ms);
  const time = d.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
  if (d.toDateString() === new Date(now).toDateString()) return `Today ${time}`;
  if (d.toDateString() === new Date(now - 86_400_000).toDateString()) return `Yesterday ${time}`;
  return `${d.toLocaleDateString(undefined, { day: "numeric", month: "short", ...(d.getFullYear() !== new Date(now).getFullYear() && { year: "numeric" }) })} ${time}`;
}

/** What's known so far, with a page that starts at its `from` in place of what was there. */
export const joinPage = (known: TranscriptData | null, page: TranscriptData): TranscriptData => ({ ...page, paragraphs: [...(known?.paragraphs.slice(0, page.from) ?? []), ...page.paragraphs] });
