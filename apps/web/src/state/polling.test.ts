import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { startVisibleInterval } from "./polling";

function setHidden(hidden: boolean): void {
  Object.defineProperty(document, "hidden", { configurable: true, get: () => hidden });
  document.dispatchEvent(new Event("visibilitychange"));
}

describe("startVisibleInterval", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    setHidden(false);
  });
  afterEach(() => {
    vi.useRealTimers();
    setHidden(false);
  });

  it("calls about every interval until it is stopped", async () => {
    const callback = vi.fn();
    const stop = startVisibleInterval(callback, 1000);
    await vi.advanceTimersByTimeAsync(3500);
    expect(callback).toHaveBeenCalledTimes(3);
    stop();
    await vi.advanceTimersByTimeAsync(5000);
    expect(callback).toHaveBeenCalledTimes(3);
  });

  it("skips ticks while the tab is hidden", async () => {
    const callback = vi.fn();
    const stop = startVisibleInterval(callback, 1000);
    setHidden(true);
    await vi.advanceTimersByTimeAsync(5000);
    expect(callback).not.toHaveBeenCalled();
    stop();
  });

  it("does not start a request while the previous one is still running", async () => {
    let finish: () => void = () => undefined;
    const callback = vi.fn(
      () =>
        new Promise<void>((resolve) => {
          finish = resolve;
        }),
    );
    const stop = startVisibleInterval(callback, 1000);
    await vi.advanceTimersByTimeAsync(1000);
    expect(callback).toHaveBeenCalledTimes(1);
    // Five more ticks pass while the request hangs.
    await vi.advanceTimersByTimeAsync(5000);
    expect(callback).toHaveBeenCalledTimes(1);
    finish();
    await vi.advanceTimersByTimeAsync(1000);
    expect(callback).toHaveBeenCalledTimes(2);
    stop();
  });

  it("backs off exponentially after errors, up to a cap, and recovers on success", async () => {
    let fail = true;
    const times: number[] = [];
    const callback = vi.fn(() => {
      times.push(Date.now());
      return fail ? Promise.reject(new Error("down")) : Promise.resolve();
    });
    const t0 = Date.now();
    const stop = startVisibleInterval(callback, 1000, false, { maxBackoffMs: 8000 });
    await vi.advanceTimersByTimeAsync(40_000);
    // 1s, then +2s, +4s, +8s, and then every 8s: the gaps double and stop at the cap.
    const gaps = times.slice(1).map((t, i) => t - (times[i] ?? t0));
    expect(times[0]).toBe(t0 + 1000);
    expect(gaps.slice(0, 4)).toEqual([2000, 4000, 8000, 8000]);
    expect(Math.max(...gaps)).toBe(8000);

    fail = false;
    await vi.advanceTimersByTimeAsync(8000);
    const after = callback.mock.calls.length;
    // One success and the pace is the plain interval again.
    await vi.advanceTimersByTimeAsync(3000);
    expect(callback.mock.calls.length).toBe(after + 3);
    stop();
  });

  it("counts a callback that returns false as a failure", async () => {
    const callback = vi.fn(() => false);
    const stop = startVisibleInterval(callback, 1000, false, { maxBackoffMs: 4000 });
    await vi.advanceTimersByTimeAsync(1000);
    await vi.advanceTimersByTimeAsync(1000);
    expect(callback).toHaveBeenCalledTimes(1); // the second wait is 2s, not 1s
    await vi.advanceTimersByTimeAsync(1000);
    expect(callback).toHaveBeenCalledTimes(2);
    stop();
  });

  it("staggers the refetch when the tab becomes visible, so pollers do not fire together", async () => {
    const early = vi.fn();
    const late = vi.fn();
    const stopA = startVisibleInterval(early, 60_000, true, { random: () => 0.1 });
    const stopB = startVisibleInterval(late, 60_000, true, { random: () => 0.9 });
    setHidden(true);
    await vi.advanceTimersByTimeAsync(1000);
    setHidden(false);
    expect(early).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(200); // 0.1 x 1500 = 150ms
    expect(early).toHaveBeenCalledTimes(1);
    expect(late).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1200); // 0.9 x 1500 = 1350ms
    expect(late).toHaveBeenCalledTimes(1);
    stopA();
    stopB();
  });

  it("does not follow a visible refetch with an interval tick right away", async () => {
    const callback = vi.fn();
    // A tick is due 100ms after the tab comes back.
    const stop = startVisibleInterval(callback, 1000, true, { visibleJitterMs: 0 });
    setHidden(true);
    await vi.advanceTimersByTimeAsync(900);
    setHidden(false);
    await vi.advanceTimersByTimeAsync(0);
    expect(callback).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(500); // the old tick would have fired in here
    expect(callback).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(600);
    expect(callback).toHaveBeenCalledTimes(2);
    stop();
  });

  it("does not run when stopped while a request is in flight", async () => {
    let finish: () => void = () => undefined;
    const callback = vi.fn(
      () =>
        new Promise<void>((resolve) => {
          finish = resolve;
        }),
    );
    const stop = startVisibleInterval(callback, 1000);
    await vi.advanceTimersByTimeAsync(1000);
    stop();
    finish();
    await vi.advanceTimersByTimeAsync(10_000);
    expect(callback).toHaveBeenCalledTimes(1);
  });
});
