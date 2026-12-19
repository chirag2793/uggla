import { act, render } from "@testing-library/react";
import * as React from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useLiquidIndicator } from "./liquid-motion";

function Harness(): React.ReactElement {
  const root = React.useRef<HTMLDivElement>(null);
  const indicator = React.useRef<HTMLSpanElement>(null);
  useLiquidIndicator(root, indicator, { selected: '[data-state="active"]', item: "button" });
  return (
    <div ref={root} data-testid="root">
      <span ref={indicator} data-testid="indicator" />
      <button data-state="active">One</button>
      <button data-state="inactive">Two</button>
    </div>
  );
}

const flush = async (): Promise<void> => {
  await act(async () => {
    await Promise.resolve();
  });
};

describe("useLiquidIndicator layout reads", () => {
  beforeEach(() => {
    vi.stubGlobal(
      "ResizeObserver",
      class {
        observe(): void {}
        unobserve(): void {}
        disconnect(): void {}
      },
    );
  });
  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    document.documentElement.removeAttribute("data-theme");
  });

  it("asks for the indicator's computed style once, not on every mutation", async () => {
    const view = render(<Harness />);
    const indicator = view.getByTestId("indicator");
    const read = vi.spyOn(window, "getComputedStyle");
    const indicatorReads = (): number => read.mock.calls.filter(([el]) => el === indicator).length;
    const buttons = view.getAllByRole("button");

    for (let i = 0; i < 20; i += 1) {
      buttons[i % 2]?.setAttribute("data-state", "active");
      buttons[(i + 1) % 2]?.setAttribute("data-state", "inactive");
      await flush();
    }
    expect(indicatorReads()).toBe(0);
  });

  it("asks again once, after the theme changes", async () => {
    const view = render(<Harness />);
    const indicator = view.getByTestId("indicator");
    const read = vi.spyOn(window, "getComputedStyle");
    const indicatorReads = (): number => read.mock.calls.filter(([el]) => el === indicator).length;

    document.documentElement.setAttribute("data-theme", "glass-dark");
    await flush();
    const afterTheme = indicatorReads();
    expect(afterTheme).toBe(1);

    for (let i = 0; i < 10; i += 1) {
      view.getAllByRole("button")[0]?.setAttribute("data-state", i % 2 ? "active" : "inactive");
      await flush();
    }
    expect(indicatorReads()).toBe(afterTheme);
  });
});
