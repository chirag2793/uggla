import { act, cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Constellation } from "./Constellation";

type Observe = (entries: Partial<IntersectionObserverEntry>[]) => void;

let report: Observe = () => undefined;
let frames: FrameRequestCallback[] = [];

beforeEach(() => {
  frames = [];
  vi.stubGlobal("requestAnimationFrame", (cb: FrameRequestCallback) => frames.push(cb));
  vi.stubGlobal("cancelAnimationFrame", () => undefined);
  vi.stubGlobal(
    "IntersectionObserver",
    class {
      constructor(cb: Observe) {
        report = cb;
      }
      observe(): void {}
      disconnect(): void {}
    },
  );
  // jsdom has no canvas; a bare 2d context is enough for the loop to run.
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(
    new Proxy({}, { get: () => () => undefined }) as unknown as CanvasRenderingContext2D,
  );
  vi.stubGlobal("matchMedia", () => ({ matches: false }));
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

/** Run the pending frame and say whether it asked for another one. */
function tick(): boolean {
  const next = frames.shift();
  const before = frames.length;
  act(() => next?.(performance.now()));
  return frames.length > before;
}

describe("Constellation", () => {
  it("keeps drawing while it is on screen", () => {
    render(<Constellation size={120} />);
    expect(tick()).toBe(true);
    expect(tick()).toBe(true);
  });

  it("stops asking for frames once it is hidden behind another page", () => {
    render(<Constellation size={120} />);
    act(() => {
      report([{ isIntersecting: false }]);
    });
    // The frame already in flight may finish, but it must not schedule another.
    expect(tick()).toBe(false);
  });

  it("starts again when it is shown", () => {
    render(<Constellation size={120} />);
    act(() => {
      report([{ isIntersecting: false }]);
    });
    frames.length = 0;
    act(() => {
      report([{ isIntersecting: true }]);
    });
    expect(frames.length).toBe(1);
  });
});
