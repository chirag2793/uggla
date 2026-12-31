import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  cutPoint,
  drawRate,
  finishRate,
  MAX_RATE,
  MIN_RATE,
  STEP_MS,
  useSmoothedReply,
} from "./smoothReply";

describe("drawRate", () => {
  it("never crawls and never jumps, and speeds up with the backlog", () => {
    expect(drawRate(0)).toBe(MIN_RATE);
    expect(drawRate(5)).toBe(75);
    expect(drawRate(100)).toBe(455);
    expect(drawRate(1_000_000)).toBe(MAX_RATE);
    expect(drawRate(40)).toBeGreaterThan(drawRate(10));
  });
});

describe("cutPoint", () => {
  it("draws the count asked for, and at least one character", () => {
    expect(cutPoint("hello world", 0, 4)).toBe(4);
    expect(cutPoint("hello world", 4, 0)).toBe(5);
    expect(cutPoint("hi", 0, 50)).toBe(2);
  });

  it("does not split a character made of two code units", () => {
    const text = "a😀b";
    expect(cutPoint(text, 0, 2)).toBe(3);
  });

  it("does not leave half of a pair of markdown marks showing", () => {
    expect(cutPoint("ab**bold**", 0, 3)).toBe(4);
    expect(cutPoint("a`b`", 0, 2)).toBe(2);
    expect(cutPoint("```js", 0, 1)).toBe(2);
  });
});

describe("useSmoothedReply", () => {
  let now = 0;
  const frames: FrameRequestCallback[] = [];

  beforeEach(() => {
    now = 0;
    frames.length = 0;
    vi.spyOn(performance, "now").mockImplementation(() => now);
    vi.stubGlobal("requestAnimationFrame", (cb: FrameRequestCallback) => frames.push(cb));
    vi.stubGlobal("cancelAnimationFrame", () => undefined);
    vi.stubGlobal(
      "matchMedia",
      vi.fn().mockReturnValue({ matches: false, addEventListener: vi.fn() }),
    );
  });
  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  /** Plays frames of `ms` each until `until` ms have passed. */
  const play = (until: number, ms = 16): void => {
    const end = now + until;
    while (now < end) {
      now += ms;
      const pending = frames.splice(0);
      act(() => {
        for (const cb of pending) {
          cb(now);
        }
      });
    }
  };

  it("draws a reply that arrives at once a little at a time, then all of it", () => {
    const reply = "x".repeat(200);
    const { result, rerender } = renderHook(({ text }) => useSmoothedReply(text, true), {
      initialProps: { text: "" },
    });
    rerender({ text: reply });
    expect(result.current.length).toBeLessThan(reply.length);
    play(STEP_MS * 3);
    const early = result.current.length;
    expect(early).toBeGreaterThan(0);
    expect(early).toBeLessThan(reply.length);
    play(300);
    expect(result.current.length).toBeGreaterThan(early);
    play(3000);
    expect(result.current).toBe(reply);
  });

  it("keeps drawing in order while more arrives, and never runs ahead of what has arrived", () => {
    const { result, rerender } = renderHook(({ text }) => useSmoothedReply(text, true), {
      initialProps: { text: "" },
    });
    let reply = "";
    for (let i = 0; i < 20; i += 1) {
      reply += "word ";
      rerender({ text: reply });
      play(40);
      expect(reply.startsWith(result.current)).toBe(true);
    }
    play(3000);
    expect(result.current).toBe(reply);
  });

  it("catches up within about two seconds once the reply is complete, however long it is", () => {
    const reply = "x".repeat(12_000);
    const { result, rerender } = renderHook(
      ({ text, complete }) => useSmoothedReply(text, true, complete),
      { initialProps: { text: "", complete: false } },
    );
    rerender({ text: reply, complete: false });
    play(200);
    rerender({ text: reply, complete: true });
    play(STEP_MS * 3);
    expect(result.current.length).toBeLessThan(reply.length);
    play(2000);
    expect(result.current).toBe(reply);
  });

  it("ends a short reply at the pace it was written at", () => {
    for (const backlog of [0, 5, 90, 200]) {
      expect(finishRate(backlog)).toBe(drawRate(backlog));
    }
  });

  it("does not go on writing after a stop", () => {
    const { result, rerender } = renderHook(
      ({ text, smooth }) => useSmoothedReply(text, smooth, !smooth),
      { initialProps: { text: "", smooth: true } },
    );
    const reply = "word ".repeat(400);
    rerender({ text: reply, smooth: true });
    play(100);
    rerender({ text: reply, smooth: false });
    const atStop = result.current;
    play(3000);
    expect(result.current).toBe(atStop);
  });

  it("shows a reply that was there when the row appeared, in full", () => {
    const { result } = renderHook(() => useSmoothedReply("already written", true));
    expect(result.current).toBe("already written");
  });

  it("shows everything at once when the run was not watched", () => {
    const { result, rerender } = renderHook(({ text }) => useSmoothedReply(text, false), {
      initialProps: { text: "" },
    });
    rerender({ text: "all of it" });
    expect(result.current).toBe("all of it");
  });

  it("shows everything at once when the person asked for less motion", () => {
    vi.stubGlobal(
      "matchMedia",
      vi.fn().mockReturnValue({ matches: true, addEventListener: vi.fn() }),
    );
    const { result, rerender } = renderHook(({ text }) => useSmoothedReply(text, true), {
      initialProps: { text: "" },
    });
    rerender({ text: "all of it" });
    expect(result.current).toBe("all of it");
  });
});
