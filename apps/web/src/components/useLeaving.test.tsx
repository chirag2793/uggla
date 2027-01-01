import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useLeaving } from "./useLeaving";

const [A, B, C] = [{ id: "a" }, { id: "b" }, { id: "c" }];

describe("useLeaving", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("keeps a removed item in its place for a moment, then lets it go", () => {
    const { result, rerender } = renderHook(({ items }) => useLeaving(items), {
      initialProps: { items: [A, B, C] },
    });
    rerender({ items: [A, C] });
    expect(result.current.map((entry) => [entry.item.id, entry.index])).toEqual([
      ["a", 0],
      ["b", null],
      ["c", 1],
    ]);
    act(() => {
      vi.advanceTimersByTime(300);
    });
    expect(result.current.map((entry) => entry.item.id)).toEqual(["a", "c"]);
  });

  it("shows an item once when it comes straight back", () => {
    const { result, rerender } = renderHook(({ items }) => useLeaving(items), {
      initialProps: { items: [A, B] },
    });
    rerender({ items: [A] });
    rerender({ items: [A, B] });
    expect(result.current.map((entry) => entry.item.id)).toEqual(["a", "b"]);
  });

  it("keeps folding away while the list is read again", () => {
    const { result, rerender } = renderHook(({ items }) => useLeaving(items), {
      initialProps: { items: [A, B, C] },
    });
    rerender({ items: [A, C] });
    act(() => {
      vi.advanceTimersByTime(200);
    });
    rerender({ items: [A, C] });
    expect(result.current.map((entry) => entry.item.id)).toEqual(["a", "b", "c"]);
    act(() => {
      vi.advanceTimersByTime(100);
    });
    expect(result.current.map((entry) => entry.item.id)).toEqual(["a", "c"]);
  });
});
