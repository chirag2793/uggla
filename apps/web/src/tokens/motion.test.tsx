import { render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { AppIntlProvider } from "../i18n";
import { LiveStep } from "../features/chat/LiveStep";
import { installPointerSheen } from "./pointerSheen";
import { applyTheme } from "./themes";

describe("motion hooks", () => {
  it("marks the live step as leaving once the run has ended", () => {
    render(
      <AppIntlProvider>
        <LiveStep steps={[]} avatar={null} leaving onStop={() => {}} />
      </AppIntlProvider>,
    );
    expect(screen.getByRole("status").getAttribute("data-leaving")).toBe("true");
  });

  it("fades colours across a theme change, then stops", () => {
    vi.useFakeTimers();
    const root = document.documentElement;
    applyTheme("glass-light");
    expect(root.classList.contains("theme-fading")).toBe(false);
    applyTheme("glass-dark");
    expect(root.classList.contains("theme-fading")).toBe(true);
    vi.advanceTimersByTime(400);
    expect(root.classList.contains("theme-fading")).toBe(false);
    vi.useRealTimers();
  });

  it("tracks cursor sheen coordinates on focal glass surfaces and respects reduced motion", () => {
    vi.stubGlobal(
      "matchMedia",
      vi.fn().mockImplementation((q: string) => ({
        matches: q === "(hover: hover)",
        media: q,
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
      })),
    );
    document.documentElement.setAttribute("data-theme", "glass-dark");
    document.documentElement.setAttribute("data-ug-reduce-motion", "0");

    const rafCallbacks: FrameRequestCallback[] = [];
    const rafSpy = vi.spyOn(window, "requestAnimationFrame").mockImplementation((cb) => {
      rafCallbacks.push(cb);
      return rafCallbacks.length;
    });

    const form = document.createElement("form");
    form.className = "composer";
    vi.spyOn(form, "getBoundingClientRect").mockReturnValue({
      left: 100,
      top: 200,
      right: 500,
      bottom: 300,
      width: 400,
      height: 100,
      x: 100,
      y: 200,
      toJSON: () => ({}),
    });
    document.body.appendChild(form);

    const stop = installPointerSheen();
    form.dispatchEvent(
      new MouseEvent("pointermove", { bubbles: true, clientX: 180, clientY: 235 }),
    );
    for (const cb of rafCallbacks) {
      cb(16);
    }
    expect(form.dataset.sheen).toBe("active");
    expect(form.style.getPropertyValue("--ug-sheen-x")).toBe("80px");
    expect(form.style.getPropertyValue("--ug-sheen-y")).toBe("35px");

    document.documentElement.setAttribute("data-ug-reduce-motion", "1");
    form.dispatchEvent(
      new MouseEvent("pointermove", { bubbles: true, clientX: 200, clientY: 240 }),
    );
    expect(form.dataset.sheen).toBeUndefined();

    stop();
    form.remove();
    rafSpy.mockRestore();
    vi.unstubAllGlobals();
  });

  describe("pointer sheen and accessibility modes", () => {
    let rafCallbacks: FrameRequestCallback[] = [];
    let stop: () => void = () => undefined;
    let form: HTMLFormElement;
    let matchMediaCalls = 0;

    function setup(active: readonly string[]): void {
      matchMediaCalls = 0;
      vi.stubGlobal(
        "matchMedia",
        vi.fn().mockImplementation((q: string) => {
          matchMediaCalls += 1;
          return {
            matches: q === "(hover: hover)" || active.includes(q),
            media: q,
            addEventListener: vi.fn(),
            removeEventListener: vi.fn(),
          };
        }),
      );
      document.documentElement.setAttribute("data-theme", "glass-dark");
      document.documentElement.setAttribute("data-ug-reduce-motion", "0");
      document.documentElement.removeAttribute("data-ug-reduce-transparency");
      rafCallbacks = [];
      vi.spyOn(window, "requestAnimationFrame").mockImplementation((cb) => {
        rafCallbacks.push(cb);
        return rafCallbacks.length;
      });
      form = document.createElement("form");
      form.className = "composer";
      document.body.appendChild(form);
      stop = installPointerSheen();
    }

    function move(): void {
      form.dispatchEvent(new MouseEvent("pointermove", { bubbles: true, clientX: 5, clientY: 5 }));
      for (const cb of rafCallbacks) {
        cb(16);
      }
    }

    afterEach(() => {
      stop();
      form.remove();
      vi.restoreAllMocks();
      vi.unstubAllGlobals();
    });

    it("moves the sheen when nothing is asked for", () => {
      setup([]);
      move();
      expect(form.dataset.sheen).toBe("active");
    });

    it.each([
      ["reduced motion", "(prefers-reduced-motion: reduce)"],
      ["reduced transparency", "(prefers-reduced-transparency: reduce)"],
      ["forced colours", "(forced-colors: active)"],
    ])("holds the sheen back for %s", (_name, query) => {
      setup([query]);
      move();
      expect(form.dataset.sheen).toBeUndefined();
    });

    it("holds the sheen back when Glassy UI's reduced transparency switch is on", () => {
      setup([]);
      document.documentElement.setAttribute("data-ug-reduce-transparency", "1");
      move();
      expect(form.dataset.sheen).toBeUndefined();
    });

    it("does not call matchMedia again on every pointer move", () => {
      setup([]);
      const afterInstall = matchMediaCalls;
      for (let i = 0; i < 50; i += 1) {
        move();
      }
      expect(matchMediaCalls).toBe(afterInstall);
    });
  });
});
