import * as React from "react";

export function topbarPosition(hasNav: boolean) {
  return hasNav ? "-top-16 xl:top-0" : "top-0";
}

/** A negative sticky top lets the first row scroll out of view. */
export function stickyHeight(position: string, height: number, top = 0) {
  return position === "sticky" ? `${height + Math.min(top, 0)}px` : "0px";
}

export function useBarHeight(name: "--app-header-h" | "--app-footer-h" | "--page-header-h") {
  return React.useCallback((node: HTMLElement | null) => {
    if (!node) return;
    const root = document.documentElement;
    const publish = () => {
      const { position, top } = getComputedStyle(node);
      root.style.setProperty(name, stickyHeight(position, node.offsetHeight, parseFloat(top) || 0));
    };
    publish();
    const observer = new ResizeObserver(publish);
    observer.observe(node, { box: "border-box" });
    // The position can change at a breakpoint even if the size stays the same.
    window.addEventListener("resize", publish);
    return () => {
      observer.disconnect();
      window.removeEventListener("resize", publish);
      root.style.removeProperty(name);
    };
  }, [name]);
}
