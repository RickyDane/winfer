/** The backends a model spec can run on (`claude/opus` → Claude Code), as the desktop names them. */
const BACKENDS: Record<string, string> = {
  chatgpt: "ChatGPT",
  claude: "Claude Code",
  codex: "Codex",
  agy: "Antigravity",
  cursor: "Cursor",
  opencode: "OpenCode",
  pi: "Pi",
  muse: "Muse Code",
  local: "Local model",
};
export const backendOf = (spec: string) => {
  const id = spec.split("/")[0];
  return BACKENDS[id] ? { id, name: BACKENDS[id] } : null;
};

const EFFORT_LABELS: Record<string, string> = { default: "Default", none: "None", minimal: "Minimal", low: "Low", medium: "Medium", high: "High", xhigh: "Extra high", max: "Max", ultra: "Ultra" };
export const effortLabel = (level: string) => EFFORT_LABELS[level] ?? level.charAt(0).toUpperCase() + level.slice(1);
