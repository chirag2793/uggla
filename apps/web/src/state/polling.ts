/** A poll callback may return nothing or a promise; `false` (or a rejection) counts as a failure. */
export type PollResult = unknown;

export interface PollOptions {
  /**
   * When a hidden tab becomes visible again, run the callback once, after a random wait of up to
   * this many ms, so that several pollers waking together do not all fire in the same frame.
   * Default 1500. 0 runs it straight away.
   */
  readonly visibleJitterMs?: number;
  /** The longest wait between two polls after failures. Default 8 intervals, and at most 5 min. */
  readonly maxBackoffMs?: number;
  /** Where the jitter comes from. Tests pass a fixed one. */
  readonly random?: () => number;
}

/**
 * Runs `callback` about every `intervalMs`, skipping ticks while the tab is hidden.
 *
 * - One request at a time: a tick that arrives while the previous call is still running is
 *   skipped, so a slow server is not buried in requests.
 * - After a failure (the callback rejects, or returns `false`) the wait doubles, up to
 *   `maxBackoffMs`, and goes back to `intervalMs` on the next success.
 * - When `runOnVisible` is true, the tab becoming visible runs the callback once, after a short
 *   random wait. That run replaces the pending tick, so it is not followed right away by an
 *   interval tick of the same poller.
 *
 * Returns a function that stops it.
 */
export function startVisibleInterval(
  callback: () => PollResult,
  intervalMs: number,
  runOnVisible = false,
  options: PollOptions = {},
): () => void {
  const jitterMs = options.visibleJitterMs ?? 1500;
  const maxBackoffMs = options.maxBackoffMs ?? Math.min(intervalMs * 8, 5 * 60_000);
  const random = options.random ?? Math.random;
  const hidden = (): boolean => typeof document !== "undefined" && document.hidden;

  let timer: number | undefined;
  let stopped = false;
  let inFlight = false;
  let failures = 0;

  const wait = (): number =>
    Math.min(intervalMs * 2 ** failures, Math.max(maxBackoffMs, intervalMs));

  const schedule = (ms: number): void => {
    window.clearTimeout(timer);
    if (!stopped) {
      timer = window.setTimeout(() => void run(), ms);
    }
  };

  const run = async (): Promise<void> => {
    if (stopped) {
      return;
    }
    if (hidden() || inFlight) {
      schedule(wait());
      return;
    }
    inFlight = true;
    let ok = true;
    try {
      ok = (await callback()) !== false;
    } catch {
      ok = false;
    }
    inFlight = false;
    failures = ok ? 0 : Math.min(failures + 1, 16);
    schedule(wait());
  };

  const onVisibility = (): void => {
    if (!hidden()) {
      schedule(Math.floor(random() * jitterMs));
    }
  };

  if (runOnVisible && typeof document !== "undefined") {
    document.addEventListener("visibilitychange", onVisibility);
  }
  schedule(intervalMs);

  return () => {
    stopped = true;
    window.clearTimeout(timer);
    if (runOnVisible && typeof document !== "undefined") {
      document.removeEventListener("visibilitychange", onVisibility);
    }
  };
}
