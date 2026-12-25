// The demo machine's transcripts (`?mock`).
import type { DesktopMsg, PhoneMsg, SummaryStyle, TranscriptData, TranscriptSegment } from "./protocol";

interface Said {
  tid: string;
  name: string;
  started: number;
  ended: number | null;
  paragraphs: TranscriptSegment[];
  summary: { style: SummaryStyle; text: string } | null;
  making?: boolean;
}

const LINES = ["So the beta goes out on Friday, if the installer holds up.", "It failed twice on a clean machine yesterday.", "Ana, can you look at the signature check?", "And pricing stays open until we asked the first customers."];
const SUMMARY = "The beta ships on Friday if the installer is fixed. Pricing stays open until the first customers were asked.\n\n## Key points\n\n- The installer failed twice on a clean machine.\n- Nobody owns pricing yet.\n\n## Action items\n\n- [ ] Ana: fix the installer's signature check\n- [ ] Ask three customers about pricing";
const todos = (text: string) => [...text.matchAll(/^- \[ \] (.+)$/gm)].map((m) => m[1]);

export class MockTranscripts {
  private items: Said[];
  private recording: { tid: string; timer: ReturnType<typeof setInterval> } | null = null;

  constructor(private tell: (msg: DesktopMsg) => void) {
    const now = Date.now();
    const talk = (tid: string, name: string, ago: number, summary: Said["summary"]): Said => ({
      tid, name, started: now - ago, ended: now - ago + 80_000, paragraphs: LINES.map((text, i) => ({ at: 4_000 + i * 19_000, text })), summary,
    });
    this.items = [talk("t2", "Beta release on Friday", 5_400_000, { style: "smart", text: SUMMARY }), talk("t1", "Okay, notes to self about the onboarding…", 90_000_000, null)];
  }

  private changed = () => this.tell({ t: "transcripts", tid: this.recording?.tid ?? null });
  private item = (s: Said) => ({ tid: s.tid, name: s.name, started: s.started, durationMs: (s.ended ?? Date.now()) - s.started, live: this.recording?.tid === s.tid, making: !!s.making, summarized: !!s.summary });

  private list(query = "") {
    const words = query.toLowerCase().split(/\s+/).filter(Boolean);
    const items = this.items.filter((s) => words.every((w) => `${s.name} ${s.paragraphs.map((p) => p.text).join(" ")}`.toLowerCase().includes(w)));
    return { items: items.map(this.item), recording: this.recording && { tid: this.recording.tid, stopping: false }, cant: null };
  }

  /** Everything but `thread`. */
  handle(msg: Extract<PhoneMsg, { t: "transcripts.call" }>): { value?: unknown; error?: string } {
    const s = this.items.find((x) => x.tid === msg.tid);
    switch (msg.op) {
      case "list":
        return { value: this.list(msg.query as string) };
      case "start": {
        if (this.recording) return { value: this.list() };
        const said: Said = { tid: `t${Date.now()}`, name: "New transcript", started: Date.now(), ended: null, paragraphs: [], summary: null };
        this.items.unshift(said);
        const timer = setInterval(() => {
          said.paragraphs.push({ at: Date.now() - said.started, text: LINES[said.paragraphs.length % LINES.length] });
          said.name = said.paragraphs[0].text;
          this.changed();
        }, 2_000);
        this.recording = { tid: said.tid, timer };
        this.changed();
        return { value: this.list() };
      }
      case "stop":
        this.close();
        return { value: this.list() };
      case "add": {
        const tid = `p${msg.key as string}`;
        let known = this.items.find((x) => x.tid === tid);
        const segments = msg.segments as TranscriptSegment[];
        const from = msg.from as number;
        if (!known) {
          if (from > 0) return { value: { tid, have: 0, gone: true } };
          known = { tid, name: segments[0]?.text ?? "New transcript", started: msg.started as number, ended: msg.started as number, paragraphs: [], summary: null };
          this.items.unshift(known);
        }
        if (from <= known.paragraphs.length) known.paragraphs.push(...segments.slice(known.paragraphs.length - from));
        known.ended = (msg.ended as number | undefined) ?? known.started + (known.paragraphs.at(-1)?.at ?? 0);
        this.changed();
        return { value: { tid, have: known.paragraphs.length } };
      }
    }
    if (!s) return { error: "That transcript is gone." };
    switch (msg.op) {
      case "get": {
        const from = Math.min((msg.from as number) ?? 0, s.paragraphs.length);
        const value: TranscriptData = { ...this.item(s), from, paragraphs: s.paragraphs.slice(from), next: null, summary: s.summary, actions: s.summary ? todos(s.summary.text) : [] };
        return { value };
      }
      case "summarize":
        s.making = true;
        setTimeout(() => {
          s.making = false;
          s.summary = { style: msg.style as SummaryStyle, text: SUMMARY };
          this.changed();
        }, 1_500);
        return { value: this.item(s) };
      case "rename":
        s.name = (msg.title as string) || s.name;
        this.changed();
        return {};
      case "delete":
        if (this.recording?.tid === s.tid) return { error: "It's still being recorded. Stop it first." };
        this.items = this.items.filter((x) => x !== s);
        this.changed();
        return {};
    }
    return { error: `unknown op ${msg.op}` };
  }

  close() {
    if (!this.recording) return;
    clearInterval(this.recording.timer);
    const s = this.items.find((x) => x.tid === this.recording?.tid);
    if (s) s.ended = Date.now();
    this.recording = null;
    this.changed();
  }
}
