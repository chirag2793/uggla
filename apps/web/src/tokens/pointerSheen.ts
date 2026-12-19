const SHEEN_SELECTOR =
  ".signin__card, .composer, .bot-card, .lg-dialog-content.palette, .app-content:not(.app-content--chat) .ui-card";

/**
 * Tracks cursor position across focal glass surfaces via CSS custom properties without causing
 * React re-renders. Active only on hover-capable pointers when a glass theme is on and the person
 * has not asked for less motion or less transparency (or forced colours).
 */
export function installPointerSheen(): () => void {
  if (typeof window === "undefined" || typeof document === "undefined") {
    return () => {};
  }
  const canHover =
    typeof window.matchMedia === "function" && window.matchMedia("(hover: hover)").matches;
  if (!canHover) {
    return () => {};
  }
  // MediaQueryLists stay live, so they are made once here and only read on each pointer move,
  // rather than asking matchMedia to parse and evaluate a query hundreds of times a second.
  const reduceMotion = window.matchMedia("(prefers-reduced-motion: reduce)");
  const reduceTransparency = window.matchMedia("(prefers-reduced-transparency: reduce)");
  const forcedColors = window.matchMedia("(forced-colors: active)");

  let activeEl: HTMLElement | null = null;
  let raf = 0;
  let pendingClientX = 0;
  let pendingClientY = 0;
  let pendingTarget: HTMLElement | null = null;

  const clearActive = (): void => {
    if (activeEl) {
      delete activeEl.dataset.sheen;
      activeEl.style.removeProperty("--ug-sheen-x");
      activeEl.style.removeProperty("--ug-sheen-y");
      activeEl = null;
    }
  };

  const applyFrame = (): void => {
    raf = 0;
    const target = pendingTarget;
    if (!target || !target.isConnected) {
      clearActive();
      return;
    }
    if (activeEl && activeEl !== target) {
      clearActive();
    }
    const rect = target.getBoundingClientRect();
    target.style.setProperty("--ug-sheen-x", `${String(Math.round(pendingClientX - rect.left))}px`);
    target.style.setProperty("--ug-sheen-y", `${String(Math.round(pendingClientY - rect.top))}px`);
    target.dataset.sheen = "active";
    activeEl = target;
  };

  const onPointerMove = (event: PointerEvent): void => {
    const root = document.documentElement;
    const isGlass = root.getAttribute("data-theme")?.startsWith("glass") ?? false;
    // The sheen is a moving highlight on a translucent pane: it stays off when the system or
    // Glassy UI asks for less motion or less transparency, and when forced colours are on.
    const held =
      reduceMotion.matches ||
      reduceTransparency.matches ||
      forcedColors.matches ||
      root.getAttribute("data-lg-reduce-motion") === "1" ||
      root.getAttribute("data-lg-reduce-transparency") === "1";
    if (!isGlass || held || !(event.target instanceof Element)) {
      pendingTarget = null;
      if (activeEl) {
        clearActive();
      }
      return;
    }
    const card = event.target.closest<HTMLElement>(SHEEN_SELECTOR);
    if (!card) {
      pendingTarget = null;
      if (activeEl) {
        clearActive();
      }
      return;
    }
    pendingTarget = card;
    pendingClientX = event.clientX;
    pendingClientY = event.clientY;
    if (!raf) {
      raf = window.requestAnimationFrame(applyFrame);
    }
  };

  const onPointerOut = (): void => {
    pendingTarget = null;
    if (raf) {
      window.cancelAnimationFrame(raf);
      raf = 0;
    }
    clearActive();
  };

  document.addEventListener("pointermove", onPointerMove, { passive: true });
  document.addEventListener("pointerleave", onPointerOut);
  window.addEventListener("blur", onPointerOut);

  return () => {
    document.removeEventListener("pointermove", onPointerMove);
    document.removeEventListener("pointerleave", onPointerOut);
    window.removeEventListener("blur", onPointerOut);
    if (raf) {
      window.cancelAnimationFrame(raf);
    }
    clearActive();
  };
}
