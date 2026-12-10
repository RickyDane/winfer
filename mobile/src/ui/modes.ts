import type { ModeOption } from "../protocol";

/** Permission modes as the mockup draws them; the desktop's mode name picks one. */
export const MODES: { id: "m-ask" | "m-edit" | "m-plan" | "m-yolo"; label: string; d: string }[] = [
  { id: "m-ask", label: "Ask", d: "Asks before every edit and command" },
  { id: "m-edit", label: "Edit", d: "Edits files, asks before commands" },
  { id: "m-plan", label: "Plan", d: "Writes a plan first, then waits for you" },
  { id: "m-yolo", label: "Autopilot", d: "Works without asking; you can still stop it" },
];
export function modeOf(mode: string | undefined, yolo?: boolean): (typeof MODES)[number] {
  const m = (mode ?? "").toLowerCase();
  // "Auto-edit" edits without asking but still asks before commands.
  if (!yolo && /auto-?edit|accept/.test(m)) return MODES[1];
  if (yolo || /yolo|auto|bypass|full/.test(m)) return MODES[3];
  if (/plan/.test(m)) return MODES[2];
  if (/edit|accept/.test(m)) return MODES[1];
  return MODES[0];
}

/** The desktop's WinferCode modes (`Mode::ALL`), for a thread started from the phone (feature `mode`). */
export const DESKTOP_MODES: ModeOption[] = [
  { id: "ask", label: "Ask", hint: "Ask before edits, commands and network" },
  { id: "auto-edit", label: "Auto-edit", hint: "File edits go through; commands still ask" },
  { id: "plan", label: "Plan", hint: "Read-only: plan without changing anything" },
  { id: "yolo-plan", label: "Autopilot plan", hint: "Plan; tools run without approval" },
  { id: "yolo", label: "Autopilot", hint: "Nothing asks" },
];

/**
 * A mode name as shown to the user. The wire ids stay `yolo` / `yolo-plan` (and `config.yolo`), and
 * desktops from before the rename still send "Yolo" / "Yolo plan" as labels: show "Autopilot".
 */
export const modeName = (label: string | undefined): string => (label ?? "").replace(/\byolo\b/gi, "Autopilot");

/** The mockup's icon for one of the desktop's modes (`ask`, `auto-edit`, `plan`, `yolo-plan` = Autopilot plan, `yolo` = Autopilot). */
export const modeIcon = (id: string) => modeOf(id.replace("auto-edit", "edit"), /^yolo$/.test(id)).id;
