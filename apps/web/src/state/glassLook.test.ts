import { readFileSync } from "node:fs";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { PictureStore } from "./customWallpaper";
import {
  PICTURE_READY_ATTRIBUTE,
  applyGlassLook,
  loadCustomWallpaper,
  setLook,
  setWallpaper,
} from "./glassLook";

describe("changing the look", () => {
  const root = document.documentElement;
  beforeEach(() => {
    vi.useFakeTimers();
    localStorage.clear();
    root.classList.remove("theme-fading");
    setLook("arctic");
    root.classList.remove("theme-fading");
    vi.advanceTimersByTime(400);
  });
  afterEach(() => {
    vi.useRealTimers();
    root.removeAttribute("data-look");
  });

  it("eases colours across, as a change of theme does, then stops", () => {
    setLook("fjord");
    expect(root.classList.contains("theme-fading")).toBe(true);
    vi.advanceTimersByTime(400);
    expect(root.classList.contains("theme-fading")).toBe(false);
  });

  it("does not fade when the look stays the same", () => {
    setLook("arctic");
    expect(root.classList.contains("theme-fading")).toBe(false);
  });
});

describe("theme fade rules", () => {
  const polish = readFileSync("src/tokens/polish.css", "utf8");

  it("does not put a pseudo-element inside :is(), where it is dropped", () => {
    // `:is(a, b::before)` drops `b::before`: card glass (painted on ::before) then snaps.
    expect(polish).not.toMatch(/:is\([^)]*::(?:before|after)/);
  });

  it("fades the card glass layer on its own rule", () => {
    expect(polish).toMatch(/html\.theme-fading \.lg-glass-surface::before\s*\{[^}]*transition:/);
  });
});

describe("the person's own wallpaper", () => {
  const root = document.documentElement;
  let finishDecode: () => void = () => undefined;

  beforeEach(() => {
    localStorage.clear();
    root.removeAttribute(PICTURE_READY_ATTRIBUTE);
    vi.stubGlobal(
      "Image",
      class {
        src = "";
        decode(): Promise<void> {
          return new Promise((resolve) => {
            finishDecode = resolve;
          });
        }
      },
    );
    URL.createObjectURL = vi.fn(() => "blob:picture");
    URL.revokeObjectURL = vi.fn();
  });
  afterEach(() => {
    vi.unstubAllGlobals();
    setWallpaper("arctic");
  });

  it("is shown only once the browser has decoded it, so the plain scene does not flash first", async () => {
    const store: PictureStore = {
      get: () => Promise.resolve(new Blob(["x"], { type: "image/png" })),
      put: () => Promise.resolve(),
      remove: () => Promise.resolve(),
    };
    setWallpaper("custom");
    applyGlassLook();
    expect(root.hasAttribute(PICTURE_READY_ATTRIBUTE)).toBe(false);

    await loadCustomWallpaper(store);
    // The picture is set (so decoding can start) but not yet shown.
    expect(root.style.getPropertyValue("--glass-custom-picture")).toBe('url("blob:picture")');
    expect(root.hasAttribute(PICTURE_READY_ATTRIBUTE)).toBe(false);

    finishDecode();
    await vi.waitFor(() => {
      expect(root.getAttribute(PICTURE_READY_ATTRIBUTE)).toBe("ready");
    });
  });

  it("keeps the layer clear until then in the stylesheet", () => {
    const glass = readFileSync("src/styles/glass.css", "utf8");
    expect(glass).toMatch(
      /\[data-wallpaper="custom"\] :is\(body, \.signin\)::before\s*\{\s*opacity: 0;/,
    );
    expect(glass).toMatch(
      /\[data-wallpaper-picture="ready"\]\s*:is\(body, \.signin\)::before\s*\{\s*opacity: 1;/,
    );
  });
});
