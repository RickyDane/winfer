import { useEffect, type RefObject } from "react";
import { haptic } from "../hooks";

/* ---------- Pull to refresh (touch only; iOS standalone has none) ---------- */
export function usePullToRefresh(scroller: RefObject<HTMLElement | null>, indicator: RefObject<HTMLElement | null>, refresh: () => Promise<unknown>) {
  useEffect(() => {
    const el = scroller.current;
    const ind = indicator.current;
    if (!el || !ind) return;
    let y0: number | null = null;
    let pull = 0;
    let busy = false;
    const show = (d: number) => {
      ind.style.opacity = String(Math.min(1, d / 50));
      ind.style.transform = `translateY(${Math.min(d, 90) - 10}px) scale(${0.6 + Math.min(1, d / 70) * 0.4})`;
      (ind.firstElementChild as HTMLElement | null)?.style.setProperty("transform", `rotate(${d * 4}deg)`);
    };
    const start = (e: TouchEvent) => {
      if (busy || el.scrollTop > 0) return;
      y0 = e.touches[0].clientY;
      pull = 0;
    };
    const move = (e: TouchEvent) => {
      if (y0 === null) return;
      const d = e.touches[0].clientY - y0;
      if (d <= 0) return;
      e.preventDefault();
      const next = d * 0.45;
      if (next >= 70 && pull < 70) haptic(10);
      pull = next;
      show(pull);
    };
    const end = async () => {
      if (y0 === null) return;
      y0 = null;
      if (pull < 70) {
        ind.style.transition = "transform .3s var(--ease), opacity .3s";
        show(0);
        setTimeout(() => (ind.style.transition = ""), 300);
        return;
      }
      busy = true;
      ind.dataset.busy = "true";
      ind.style.transition = "transform .3s var(--spring)";
      ind.style.transform = "translateY(46px) scale(1)";
      try {
        await Promise.all([refresh(), new Promise((r) => setTimeout(r, 600))]);
      } catch {
        /* the connection notice explains */
      }
      ind.dataset.busy = "false";
      show(0);
      setTimeout(() => (ind.style.transition = ""), 300);
      busy = false;
    };
    el.addEventListener("touchstart", start, { passive: true });
    el.addEventListener("touchmove", move, { passive: false });
    el.addEventListener("touchend", end);
    el.addEventListener("touchcancel", end);
    return () => {
      el.removeEventListener("touchstart", start);
      el.removeEventListener("touchmove", move);
      el.removeEventListener("touchend", end);
      el.removeEventListener("touchcancel", end);
    };
  }, [scroller, indicator, refresh]);
}
