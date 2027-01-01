import type { ModelOption } from "../protocol";

/** The backends a model spec can run on (`claude/opus` → Claude Code), as the desktop names them. */
const BACKENDS: Record<string, string> = {
  chatgpt: "ChatGPT",
  claude: "Claude Code",
  codex: "Codex",
  agy: "Antigravity",
  grok: "Grok Build",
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

/** The backends `models` run on, in their order, as the model sheet's rail. */
export const modelBackends = (models: ModelOption[]) =>
  [...new Set(models.filter((m) => m.id.includes("/")).map((m) => m.id.split("/")[0]))].map((id) => ({ id, provider: id, label: BACKENDS[id] ?? id }));

/** The models under the rail's `tab`; all of them when there's only one backend. */
export const modelsOn = (models: ModelOption[], tab: string | null) => (tab && modelBackends(models).length > 1 ? models.filter((m) => m.id.startsWith(`${tab}/`)) : models);

const EFFORT_LABELS: Record<string, string> = { default: "Default", none: "None", minimal: "Minimal", low: "Low", medium: "Medium", high: "High", xhigh: "Extra high", max: "Max", ultra: "Ultra" };
export const effortLabel = (level: string) => EFFORT_LABELS[level] ?? level.charAt(0).toUpperCase() + level.slice(1);
