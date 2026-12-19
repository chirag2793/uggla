import { readFileSync } from "node:fs";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  DEFAULT_THEME,
  DEFAULT_THEME_CHOICE,
  followsSystem,
  getSystemGlassTheme,
  GLASS_SYSTEM_THEME,
  GLASS_THEME_ATTRIBUTE,
  resolveThemeChoice,
  THEME_ATTRIBUTE,
  THEME_DESCRIPTORS,
  THEMES,
  applyTheme,
  flippedTheme,
  getAppliedTheme,
  getSystemPreferredTheme,
  glassToneOf,
  isGlassTheme,
  isThemeChoice,
  isThemeName,
  prefersReducedMotion,
  SYSTEM_THEME,
  watchSystemTheme,
} from "./themes";

describe("themes", () => {
  const originalMatchMedia =
    typeof window.matchMedia === "function" ? window.matchMedia.bind(window) : undefined;

  afterEach(() => {
    vi.unstubAllGlobals();
    document.documentElement.removeAttribute(THEME_ATTRIBUTE);
    document.documentElement.removeAttribute(GLASS_THEME_ATTRIBUTE);
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: originalMatchMedia,
    });
  });

  it("validates theme names with isThemeName and exposes descriptors", () => {
    expect(THEMES).toEqual(["light", "dark", "high-contrast", "glass-light", "glass-dark"]);
    // Glass is the default look; see DEFAULT_THEME_CHOICE.
    expect(DEFAULT_THEME).toBe("glass-light");
    expect(DEFAULT_THEME_CHOICE).toBe(GLASS_SYSTEM_THEME);
    expect(THEME_DESCRIPTORS["high-contrast"].defaultLabel).toBe("High contrast");

    expect(isThemeName("light")).toBe(true);
    expect(isThemeName("dark")).toBe(true);
    expect(isThemeName("high-contrast")).toBe(true);
    expect(isThemeName("glass-light")).toBe(true);
    expect(isThemeName("glass-dark")).toBe(true);
    expect(THEME_DESCRIPTORS["glass-dark"].defaultLabel).toBe("Glass dark");

    expect(isThemeName("sepia")).toBe(false);
    expect(isThemeName("")).toBe(false);
    expect(isThemeName(null)).toBe(false);
    expect(isThemeName(undefined)).toBe(false);
    expect(isThemeName(42)).toBe(false);
  });

  it("applies and reads themes on custom target and documentElement", () => {
    const el = document.createElement("div");
    expect(getAppliedTheme(el)).toBe("glass-light");

    el.setAttribute(THEME_ATTRIBUTE, "unknown-theme");
    expect(getAppliedTheme(el)).toBe("glass-light");

    applyTheme("dark", el);
    expect(el.getAttribute(THEME_ATTRIBUTE)).toBe("dark");
    expect(getAppliedTheme(el)).toBe("dark");

    applyTheme("high-contrast");
    expect(document.documentElement.getAttribute(THEME_ATTRIBUTE)).toBe("high-contrast");
    expect(getAppliedTheme()).toBe("high-contrast");
  });

  it("keeps Glassy UI's data-lg-theme in step with the theme switch", () => {
    const expected = {
      light: "light",
      dark: "dark",
      "high-contrast": "light",
      "glass-light": "light",
      "glass-dark": "dark",
    } as const;
    for (const theme of THEMES) {
      applyTheme(theme);
      expect(document.documentElement.getAttribute(THEME_ATTRIBUTE)).toBe(theme);
      expect(document.documentElement.getAttribute(GLASS_THEME_ATTRIBUTE)).toBe(expected[theme]);
      expect(glassToneOf(theme)).toBe(expected[theme]);
      expect(getAppliedTheme()).toBe(theme);
    }
  });

  it("flips light and dark inside a family and leaves high contrast alone", () => {
    expect(flippedTheme("light")).toBe("dark");
    expect(flippedTheme("dark")).toBe("light");
    expect(flippedTheme("glass-light")).toBe("glass-dark");
    expect(flippedTheme("glass-dark")).toBe("glass-light");
    // High contrast has no light/dark pair, so the sidebar click must not leave it.
    expect(flippedTheme("high-contrast")).toBeNull();
    expect(isThemeChoice(SYSTEM_THEME)).toBe(true);
    expect(isThemeChoice("glass-dark")).toBe(true);
    expect(isThemeChoice("sepia")).toBe(false);
  });

  it("watches the system scheme and stops when released", () => {
    const listeners = new Map<string, Set<() => void>>();
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: (query: string) => ({
        matches: false,
        media: query,
        onchange: null,
        addListener: vi.fn(),
        removeListener: vi.fn(),
        addEventListener: (_type: string, listener: () => void) => {
          const set = listeners.get(query) ?? new Set();
          set.add(listener);
          listeners.set(query, set);
        },
        removeEventListener: (_type: string, listener: () => void) => {
          listeners.get(query)?.delete(listener);
        },
        dispatchEvent: vi.fn(),
      }),
    });
    const onChange = vi.fn();
    const stop = watchSystemTheme(onChange);
    listeners.get("(prefers-color-scheme: dark)")?.forEach((listener) => {
      listener();
    });
    expect(onChange).toHaveBeenCalledTimes(1);
    stop();
    listeners.get("(prefers-color-scheme: dark)")?.forEach((listener) => {
      listener();
    });
    expect(onChange).toHaveBeenCalledTimes(1);
  });

  it("marks only the two glass themes as glass", () => {
    expect(THEMES.filter(isGlassTheme)).toEqual(["glass-light", "glass-dark"]);
  });

  it("gives both glass themes a primary action and a user bubble from the shared palette", () => {
    const css = readFileSync("src/tokens/tokens.css", "utf8");
    expect(css).toContain("--glass-primary-fill: var(--palette-blue-deep);");
    expect(css).toContain("--glass-primary-fill: var(--palette-blue-vivid);");
    expect(css).toContain("--glass-primary-ink: var(--palette-white);");
    // One bubble per glass theme, and one more for each of the three other looks in each
    // (obsidian, fjord, iris): 2 + 2 × 3. A new look has to add its own, and this count with it.
    expect(css.match(/--glass-user-bubble:/g)?.length).toBe(2 + 2 * 3);
  });

  it("handles missing document gracefully in applyTheme and getAppliedTheme", () => {
    vi.stubGlobal("document", undefined);
    expect(() => {
      applyTheme("dark");
    }).not.toThrow();
    expect(getAppliedTheme()).toBe(DEFAULT_THEME);
  });

  it("detects system preferred theme via matchMedia", () => {
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: undefined,
    });
    expect(getSystemPreferredTheme()).toBe("light");

    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: (query: string) => ({
        matches: query === "(prefers-contrast: more)",
        media: query,
        onchange: null,
        addListener: vi.fn(),
        removeListener: vi.fn(),
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
        dispatchEvent: vi.fn(),
      }),
    });
    expect(getSystemPreferredTheme()).toBe("high-contrast");

    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: (query: string) => ({
        matches: query === "(prefers-color-scheme: dark)",
        media: query,
        onchange: null,
        addListener: vi.fn(),
        removeListener: vi.fn(),
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
        dispatchEvent: vi.fn(),
      }),
    });
    expect(getSystemPreferredTheme()).toBe("dark");

    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: (query: string) => ({
        matches: false,
        media: query,
        onchange: null,
        addListener: vi.fn(),
        removeListener: vi.fn(),
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
        dispatchEvent: vi.fn(),
      }),
    });
    expect(getSystemPreferredTheme()).toBe("light");
  });

  it("follows the system with glass by default, and keeps the classic System choice classic", () => {
    const media = (dark: boolean, more: boolean) => (query: string) => ({
      matches:
        (query === "(prefers-color-scheme: dark)" && dark) ||
        (query === "(prefers-contrast: more)" && more),
      media: query,
      onchange: null,
      addListener: vi.fn(),
      removeListener: vi.fn(),
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      dispatchEvent: vi.fn(),
    });
    const cases = [
      { dark: false, more: false, glass: "glass-light", classic: "light" },
      { dark: true, more: false, glass: "glass-dark", classic: "dark" },
      // High contrast from the system still wins over glass.
      { dark: false, more: true, glass: "high-contrast", classic: "high-contrast" },
      { dark: true, more: true, glass: "high-contrast", classic: "high-contrast" },
    ] as const;
    for (const { dark, more, glass, classic } of cases) {
      Object.defineProperty(window, "matchMedia", {
        configurable: true,
        writable: true,
        value: media(dark, more),
      });
      expect(getSystemGlassTheme()).toBe(glass);
      expect(resolveThemeChoice(GLASS_SYSTEM_THEME)).toBe(glass);
      expect(resolveThemeChoice(SYSTEM_THEME)).toBe(classic);
      // A theme someone picked is kept whatever the system prefers.
      expect(resolveThemeChoice("light")).toBe("light");
      expect(resolveThemeChoice("glass-dark")).toBe("glass-dark");
    }
    expect(isThemeChoice(GLASS_SYSTEM_THEME)).toBe(true);
    expect(followsSystem(GLASS_SYSTEM_THEME)).toBe(true);
    expect(followsSystem(SYSTEM_THEME)).toBe(true);
    expect(followsSystem("glass-light")).toBe(false);
  });

  it("detects prefers-reduced-motion", () => {
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: undefined,
    });
    expect(prefersReducedMotion()).toBe(false);

    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: (query: string) => ({
        matches: query === "(prefers-reduced-motion: reduce)",
        media: query,
        onchange: null,
        addListener: vi.fn(),
        removeListener: vi.fn(),
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
        dispatchEvent: vi.fn(),
      }),
    });
    expect(prefersReducedMotion()).toBe(true);

    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: (query: string) => ({
        matches: false,
        media: query,
        onchange: null,
        addListener: vi.fn(),
        removeListener: vi.fn(),
        addEventListener: vi.fn(),
        removeEventListener: vi.fn(),
        dispatchEvent: vi.fn(),
      }),
    });
    expect(prefersReducedMotion()).toBe(false);
  });
});
