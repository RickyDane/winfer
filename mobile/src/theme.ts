import { applyNebulaVars } from "./nebula";
import type { Theme } from "./protocol";

/**
 * Light or dark, from the phone's Appearance setting: "auto" follows the system. The palette itself
 * is the design tokens in styles.css (`:root` dark, `html.light`); the desktop's theme only tells
 * which mode it uses, kept for "auto" before the system reports one.
 */
export type Appearance = "auto" | "dark" | "light";

const KEY = "winfer.appearance";
const DESKTOP = "winfer.theme";
const listeners = new Set<() => void>();

export function appearance(): Appearance {
  try {
    const v = localStorage.getItem(KEY);
    return v === "dark" || v === "light" ? v : "auto";
  } catch {
    return "auto";
  }
}

/** The mode to paint with: the setting, or with "auto" the system's. */
export function resolveMode(setting: Appearance, systemLight: boolean): "dark" | "light" {
  if (setting !== "auto") return setting;
  return systemLight ? "light" : "dark";
}

const systemLight = () => typeof matchMedia === "function" && matchMedia("(prefers-color-scheme: light)").matches;

function paint() {
  const mode = resolveMode(appearance(), systemLight());
  const root = document.documentElement;
  root.classList.toggle("light", mode === "light");
  root.dataset.mode = mode;
  root.style.colorScheme = mode;
  applyNebulaVars(mode === "light");
  document.querySelector('meta[name="theme-color"]')?.setAttribute("content", mode === "light" ? "#ffffff" : "#0f0f11");
  listeners.forEach((fn) => fn());
}

export function setAppearance(a: Appearance) {
  try {
    if (a === "auto") localStorage.removeItem(KEY);
    else localStorage.setItem(KEY, a);
  } catch {
    /* private mode */
  }
  paint();
}

export const subscribeAppearance = (fn: () => void) => {
  listeners.add(fn);
  return () => void listeners.delete(fn);
};

/** The desktop sent its theme: remembered (it says which mode winfer runs in), the tokens stay the phone's. */
export function applyTheme(theme: Theme, save = true) {
  if (!save) return;
  try {
    localStorage.setItem(DESKTOP, JSON.stringify({ id: theme.id, mode: theme.mode }));
  } catch {
    /* private mode */
  }
}

export function restoreTheme() {
  paint();
  if (typeof matchMedia === "function") matchMedia("(prefers-color-scheme: light)").addEventListener?.("change", paint);
}
