import { useCallback, useReducer } from "react";

/**
 * Which bottom sheet is up. One at a time; a sheet opened from another (the thread's `···` → In the
 * background) stacks, so closing it lands back on the one below; Escape or the scrim close the top.
 */
export type SheetAction<T> = { t: "open"; sheet: T } | { t: "push"; sheet: T } | { t: "close" } | { t: "closeAll" };

export function sheetReducer<T>(stack: T[], a: SheetAction<T>): T[] {
  switch (a.t) {
    case "open":
      return stack.length === 1 && stack[0] === a.sheet ? stack : [a.sheet];
    case "push":
      return stack[stack.length - 1] === a.sheet ? stack : [...stack, a.sheet];
    case "close":
      return stack.length ? stack.slice(0, -1) : stack;
    case "closeAll":
      return stack.length ? [] : stack;
  }
}

/** A drag on a sheet's grab area: far enough or fast enough down closes it. */
export function dragCloses(dy: number, msElapsed: number, height: number): boolean {
  if (dy <= 0) return false;
  const speed = dy / Math.max(1, msElapsed);
  return dy > Math.min(140, height * 0.3) || (dy > 24 && speed > 0.6);
}

export function useSheets<T>() {
  const [stack, dispatch] = useReducer(sheetReducer<T>, [] as T[]);
  const top = stack.length ? stack[stack.length - 1] : null;
  const open = useCallback((sheet: T) => dispatch({ t: "open", sheet }), []);
  const push = useCallback((sheet: T) => dispatch({ t: "push", sheet }), []);
  const close = useCallback(() => dispatch({ t: "close" }), []);
  const closeAll = useCallback(() => dispatch({ t: "closeAll" }), []);
  return { sheet: top, open, push, close, closeAll };
}
