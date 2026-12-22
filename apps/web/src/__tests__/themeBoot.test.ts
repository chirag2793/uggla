import { readFileSync } from "node:fs";
import { afterEach, describe, expect, it, vi } from "vitest";
import { applyGlassLook, GLASS_STRENGTH_VARIABLE, LOOK_IDS } from "../state/glassLook";
import {
  DEFAULT_THEME_CHOICE,
  glassToneOf,
  isThemeChoice,
  resolveThemeChoice,
} from "../tokens/themes";
import { WALLPAPER_IDS } from "../tokens/wallpapers";

/**
 * public/theme-boot.js puts the stored theme and glass look on <html> before the first paint, so
 * the page never paints once without a theme and then switches. It is a file loaded by a blocking
 * <script> in <head>, not inline, because the CSP allows no inline script. Nothing stored (or
 * "auto") means glass that follows the system. It cannot import the app's modules, so it repeats
 * resolveThemeChoice (src/tokens/themes.ts) and applyGlassLook (src/state/glassLook.ts); these
 * tests run it next to them and check they agree, so change them together.
 */
const BOOT = readFileSync("public/theme-boot.js", "utf8");
const INDEX = readFileSync("index.html", "utf8");

function runBoot(): void {
  // The file is a classic script with no imports; run it as the browser would.
  // eslint-disable-next-line @typescript-eslint/no-implied-eval
  const boot = new Function(BOOT) as () => void;
  boot();
}

function setMedia(media: { dark: boolean; more: boolean } | null): void {
  Object.defineProperty(window, "matchMedia", {
    configurable: true,
    writable: true,
    value:
      media === null
        ? undefined
        : (query: string) => ({
            matches:
              (query === "(prefers-color-scheme: dark)" && media.dark) ||
              (query === "(prefers-contrast: more)" && media.more),
            media: query,
            onchange: null,
            addListener: vi.fn(),
            removeListener: vi.fn(),
            addEventListener: vi.fn(),
            removeEventListener: vi.fn(),
            dispatchEvent: vi.fn(),
          }),
  });
}

function store(key: string, value: string | null): void {
  if (value === null) {
    window.localStorage.removeItem(key);
  } else {
    window.localStorage.setItem(key, value);
  }
}

function clearRoot(): void {
  const root = document.documentElement;
  for (const name of [
    "data-theme",
    "data-lg-theme",
    "data-look",
    "data-wallpaper",
    "data-glass-menus",
  ]) {
    root.removeAttribute(name);
  }
  root.style.removeProperty(GLASS_STRENGTH_VARIABLE);
}

describe("theme-boot.js", () => {
  const originalMatchMedia = window.matchMedia.bind(window);

  afterEach(() => {
    window.localStorage.clear();
    clearRoot();
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: originalMatchMedia,
    });
  });

  it("picks the same theme as the app for every stored choice and system setting", () => {
    const stored = [
      null,
      "light",
      "dark",
      "high-contrast",
      "glass-light",
      "glass-dark",
      "system",
      "auto",
      "not-a-theme",
    ];
    const systems = [
      null,
      { dark: false, more: false },
      { dark: true, more: false },
      { dark: false, more: true },
      { dark: true, more: true },
    ];
    for (const value of stored) {
      for (const system of systems) {
        store("uggla.theme", value);
        setMedia(system);
        clearRoot();
        runBoot();
        const choice = isThemeChoice(value) ? value : DEFAULT_THEME_CHOICE;
        const expected = resolveThemeChoice(choice);
        const label = `${String(value)} with ${JSON.stringify(system)}`;
        expect(document.documentElement.getAttribute("data-theme"), label).toBe(expected);
        expect(document.documentElement.getAttribute("data-lg-theme"), label).toBe(
          glassToneOf(expected),
        );
      }
    }
  });

  it("starts someone new on glass: dark when the system prefers dark, else light", () => {
    setMedia({ dark: true, more: false });
    runBoot();
    expect(document.documentElement.getAttribute("data-theme")).toBe("glass-dark");
    setMedia({ dark: false, more: false });
    runBoot();
    expect(document.documentElement.getAttribute("data-theme")).toBe("glass-light");
    setMedia({ dark: true, more: true });
    runBoot();
    expect(document.documentElement.getAttribute("data-theme")).toBe("high-contrast");
  });

  it("puts the same look, wallpaper, glass strength and menus on <html> as the app", () => {
    const looks = [null, ...LOOK_IDS, "nope"];
    const wallpapers = [null, ...WALLPAPER_IDS, "custom", "nope"];
    const strengths = [null, "0", "0.3", "1", "2", "-1", "abc", ""];
    const menus = [null, "on", "off", "maybe"];
    const app = document.createElement("div");
    for (const look of looks) {
      store("uggla.look", look);
      clearRoot();
      runBoot();
      applyGlassLook(app);
      expect(document.documentElement.getAttribute("data-look"), String(look)).toBe(
        app.getAttribute("data-look"),
      );
    }
    store("uggla.look", null);
    for (const wallpaper of wallpapers) {
      for (const strength of strengths) {
        for (const menu of menus) {
          store("uggla.wallpaper", wallpaper);
          store("uggla.glass-strength", strength);
          store("uggla.glass-menus", menu);
          clearRoot();
          runBoot();
          applyGlassLook(app);
          const root = document.documentElement;
          const label = `${String(wallpaper)} ${String(strength)} ${String(menu)}`;
          expect(root.getAttribute("data-wallpaper"), label).toBe(
            app.getAttribute("data-wallpaper"),
          );
          expect(root.getAttribute("data-glass-menus"), label).toBe(
            app.getAttribute("data-glass-menus"),
          );
          expect(root.style.getPropertyValue(GLASS_STRENGTH_VARIABLE), label).toBe(
            app.style.getPropertyValue(GLASS_STRENGTH_VARIABLE),
          );
        }
      }
    }
  });

  it("keeps working when storage cannot be read", () => {
    const spy = vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
      throw new Error("blocked");
    });
    setMedia({ dark: false, more: false });
    runBoot();
    spy.mockRestore();
    expect(document.documentElement.getAttribute("data-theme")).toBe("glass-light");
    expect(document.documentElement.getAttribute("data-look")).toBe("arctic");
    expect(document.documentElement.getAttribute("data-wallpaper")).toBe("arctic");
  });

  it("is loaded from index.html as a blocking script in <head>, before the app", () => {
    const head = INDEX.slice(0, INDEX.indexOf("</head>"));
    const tag = /<script src="\/theme-boot\.js"><\/script>/.exec(head);
    expect(tag).not.toBeNull();
    // Not a module, not deferred, not async: it must run before the first paint.
    expect(tag?.[0]).not.toMatch(/type=|defer|async/);
    expect(INDEX.indexOf("/theme-boot.js")).toBeLessThan(INDEX.indexOf("/src/main.tsx"));
    // The CSP allows no inline script, so the file must not be inlined.
    expect(head).not.toMatch(/<script>(?!<\/script>)/);
  });

  it("initializes glassy-ui preference attributes before mount and dark boot-shell fallbacks", () => {
    window.localStorage.setItem(
      "glassy-ui-preferences",
      JSON.stringify({ mode: "tinted", quality: "medium", reduceMotion: true }),
    );
    setMedia({ dark: true, more: false });
    runBoot();
    const root = document.documentElement;
    expect(root.getAttribute("data-lg-mode")).toBe("tinted");
    expect(root.getAttribute("data-lg-quality")).toBe("medium");
    expect(root.getAttribute("data-ug-reduce-motion")).toBe("1");
    expect(root.getAttribute("data-ug-reduce-transparency")).toBe("0");
    expect(INDEX).toContain('html[data-theme="glass-dark"]');
    expect(INDEX).toContain('html[data-theme="dark"] .boot-shell');
  });
});
