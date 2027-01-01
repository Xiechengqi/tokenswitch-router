"use client";

import * as React from "react";

const useBrowserLayoutEffect = typeof window === "undefined" ? React.useEffect : React.useLayoutEffect;

export function scrolledAwayFromLatest(
  lastLeft: number | null,
  { clientWidth, scrollWidth, scrollLeft }: Pick<HTMLElement, "clientWidth" | "scrollWidth" | "scrollLeft">,
) {
  // A delayed scroll event can report our last write or its new, clamped position.
  const end = scrollWidth - clientWidth;
  return lastLeft !== null && clientWidth > 0 && end > 0 && scrollLeft + 1 < Math.min(lastLeft, end);
}

export function useStartAtLatest(key: string | null) {
  const ref = React.useRef<HTMLDivElement>(null);
  useBrowserLayoutEffect(() => {
    const viewport = ref.current;
    if (!viewport || key === null) return;

    let lastLeft = 0;
    let inputLeft: number | null = null;
    const moved = () => scrolledAwayFromLatest(inputLeft, viewport);
    const align = () => {
      if (moved()) return stop();
      const { clientWidth, scrollWidth, scrollLeft } = viewport;
      if (clientWidth && scrollLeft < scrollWidth - clientWidth) viewport.scrollLeft = scrollWidth;
      lastLeft = clientWidth ? viewport.scrollLeft : 0;
    };
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(align);
    const listeners = new AbortController();
    const stop = () => {
      observer?.disconnect();
      listeners.abort();
    };

    align();
    if (!observer) return;
    observer.observe(viewport);
    if (viewport.firstElementChild) observer.observe(viewport.firstElementChild);

    const options = { passive: true, signal: listeners.signal };
    const noteInput = () => { inputLeft = lastLeft; };
    viewport.addEventListener("pointerdown", noteInput, options);
    viewport.addEventListener("touchmove", noteInput, options);
    viewport.addEventListener("wheel", e => {
      if (e.deltaX || e.shiftKey) noteInput();
    }, options);
    viewport.addEventListener("keydown", e => {
      if (["ArrowLeft", "ArrowRight", "Home", "End", "PageUp", "PageDown"].includes(e.key)) noteInput();
    }, options);
    viewport.addEventListener("scroll", () => { if (moved()) stop(); }, options);
    viewport.addEventListener("scrollend", () => { inputLeft = null; }, options);
    return stop;
  }, [key]);
  return ref;
}
