import * as React from "react";

export interface SlidingIndicatorOptions {
  /** Selector matching the currently active item inside `rootRef`. */
  readonly selected: string;
  /** Selector matching all candidate items inside `rootRef`. */
  readonly item?: string;
}

/**
 * Positions a sliding highlight pill behind the active navigation item using
 * pure CSS transform/size updates (no rAF spring physics loop).
 */
export function useSlidingIndicator(
  rootRef: React.RefObject<HTMLElement | null>,
  indicatorRef: React.RefObject<HTMLElement | null>,
  { selected }: SlidingIndicatorOptions,
): void {
  React.useLayoutEffect(() => {
    const root = rootRef.current;
    const indicator = indicatorRef.current;
    if (!root || !indicator) {
      return;
    }

    const sync = (): void => {
      const target = root.querySelector<HTMLElement>(selected);
      if (!target || target.offsetWidth === 0 || target.offsetHeight === 0) {
        indicator.setAttribute("data-empty", "");
        return;
      }
      indicator.removeAttribute("data-empty");
      indicator.style.transform = `translate3d(${String(target.offsetLeft)}px, ${String(target.offsetTop)}px, 0)`;
      indicator.style.width = `${String(target.offsetWidth)}px`;
      indicator.style.height = `${String(target.offsetHeight)}px`;
    };

    root.setAttribute("data-indicator", "ready");
    sync();

    const mutations = new MutationObserver(sync);
    mutations.observe(root, {
      attributes: true,
      subtree: true,
      childList: true,
      attributeFilter: ["aria-current", "data-state", "class"],
    });

    const resize = typeof ResizeObserver === "function" ? new ResizeObserver(sync) : null;
    resize?.observe(root);

    return () => {
      mutations.disconnect();
      resize?.disconnect();
      root.removeAttribute("data-indicator");
      indicator.removeAttribute("data-empty");
      indicator.style.removeProperty("transform");
      indicator.style.removeProperty("width");
      indicator.style.removeProperty("height");
    };
  }, [indicatorRef, rootRef, selected]);
}
