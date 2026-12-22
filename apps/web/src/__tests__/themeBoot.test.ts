import { readFileSync } from "node:fs";
import { afterEach, describe, expect, it, vi } from "vitest";
import { glassToneOf, resolveThemeChoice, storedThemeChoice } from "../tokens/themes";

/**
 * public/theme-boot.js puts the stored theme on <html> before the first paint, so the page never
 * paints once without a theme and then switches. It is a file loaded by a blocking <script> in
 * <head>, not inline, because the CSP allows no inline script. It cannot import the app's modules,
 * so it repeats storedThemeChoice and resolveThemeChoice (src/tokens/themes.ts); these tests run
 * it next to them and check they agree, so change them together.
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
  root.removeAttribute("data-theme");
  root.removeAttribute("data-lg-theme");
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
        const expected = resolveThemeChoice(storedThemeChoice(value));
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

  it("keeps working when storage cannot be read", () => {
    const spy = vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
      throw new Error("blocked");
    });
    setMedia({ dark: false, more: false });
    runBoot();
    spy.mockRestore();
    expect(document.documentElement.getAttribute("data-theme")).toBe("glass-light");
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
  });
});
