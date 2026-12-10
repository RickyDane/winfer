import type { Pane } from "../protocol";
import { backendOf } from "./models";

/** The words in a model's name that tell who makes it (as the desktop's `model_badge.rs`). */
const MAKERS: [string, RegExp][] = [
  ["claude", /\b(claude|opus|sonnet|haiku|fable|mythos)\b/],
  ["openai", /\b(o1|o3|o4|codex)\b|\bgpt/],
  ["agy", /\bgemini\b/],
  ["minimax", /\bminimax\b/],
  ["grok", /\bgrok\b/],
];

function winferMark(model: string | null | undefined): string {
  const spec = model?.trim();
  if (!spec || spec === "default" || spec === "inherit") return "winfer";
  const name = (spec.split("/").pop() ?? spec).toLowerCase().replace(/_/g, " ");
  const maker = MAKERS.find(([, words]) => words.test(name))?.[0];
  if (maker) return maker;
  const backend = backendOf(spec)?.id;
  if (!backend) return "winfer";
  return backend === "codex" || backend === "chatgpt" ? "openai" : backend;
}

/**
 * The one logo of a thread or sub-thread (a `PMark` key): winfer code shows the maker of the model it
 * runs (else that model's backend), its own mark only while that is unknown; an agent CLI keeps its
 * own; null: a shell.
 */
export const threadMark = (provider: string | null, model?: string | null): string | null => (provider === "winfer" ? winferMark(model) : provider);

/** [`threadMark`] of a pane. Older desktops send no `model`, only a chat's `config.model`. */
export const paneMark = (p: Pick<Pane, "provider" | "model" | "config">): string | null => threadMark(p.provider, p.model || p.config?.model);
