import { go, haptic } from "../hooks";
import { saveWorkspace } from "../screens/panelKit";

export type Tool = "browser" | "terminal" | "files" | "devices";

/** Opens a project's tool full screen; `term`: a terminal pane to attach (else the project's side terminal). */
export function openTool(wsId: string, tool: Tool, term?: string) {
  haptic(6);
  saveWorkspace(wsId);
  const w = encodeURIComponent(wsId);
  if (tool === "terminal") go(`/panel/terminal/${w}/${encodeURIComponent(term ?? `side-terminal-${wsId}`)}`);
  else if (tool === "devices") go(`/panel/android/${w}`);
  else go(`/panel/${tool}/${w}`);
}
