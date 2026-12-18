/**
 * Runs `callback` on an interval, skipping ticks while the tab is hidden.
 * When `runOnVisible` is true, fires `callback` immediately when the tab becomes visible again.
 */
export function startVisibleInterval(
  callback: () => void,
  intervalMs: number,
  runOnVisible = false,
): () => void {
  const tick = (): void => {
    if (typeof document !== "undefined" && document.hidden) {
      return;
    }
    callback();
  };
  const timer = window.setInterval(tick, intervalMs);
  const onVisibility = (): void => {
    if (runOnVisible && !document.hidden) {
      callback();
    }
  };
  if (runOnVisible && typeof document !== "undefined") {
    document.addEventListener("visibilitychange", onVisibility);
  }
  return () => {
    window.clearInterval(timer);
    if (runOnVisible && typeof document !== "undefined") {
      document.removeEventListener("visibilitychange", onVisibility);
    }
  };
}
