import { expect, test, type Page } from "@playwright/test";
import { openApp, resetE2eServer } from "./helpers.ts";

/**
 * One source of truth per theme. src/tokens/tokens.css sets the accent, the focus ring and the
 * active sidebar item; polish.css is imported after it and used to set them again, so buttons
 * came out navy next to a blue glass highlight. This reads what the browser resolves, for both
 * glass themes, so a second writer cannot come back unnoticed.
 */
const THEMES = ["glass-light", "glass-dark"] as const;

interface Expected {
  readonly accent: string;
  readonly focus: string;
  readonly navAccent: string;
  /** The active sidebar item: the translucent colour a glass theme uses. */
  readonly navActive: string;
}

/** "#rrggbb" or "r g b / a" to what getComputedStyle prints for it. */
function paint(value: string): string {
  if (value.startsWith("#")) {
    const n = Number.parseInt(value.slice(1), 16);
    return `rgb(${String((n >> 16) & 255)}, ${String((n >> 8) & 255)}, ${String(n & 255)})`;
  }
  return `rgba(${value.split(/[ /]+/).join(", ")})`;
}

// Glass light's blue is a shade deeper than #1a56db, which is under 4.5:1 over the wallpaper.
const EXPECTED: Record<(typeof THEMES)[number], Expected> = {
  "glass-light": {
    accent: "#1749c2",
    focus: "#1749c2",
    navAccent: "#0a6784",
    navActive: "255 255 255 / 0.85",
  },
  "glass-dark": {
    accent: "#60a5fa",
    focus: "#60a5fa",
    navAccent: "#60a5fa",
    navActive: "226 238 252 / 0.11",
  },
};

interface Resolved {
  readonly accent: string;
  readonly focus: string;
  readonly navAccent: string;
  readonly navActive: string;
  readonly highlight: string;
  readonly surface: string;
}

/** Resolve tokens through a probe element, so every colour comes back in one notation. */
async function resolveTokens(page: Page): Promise<Resolved> {
  return page.evaluate(() => {
    const probe = document.createElement("div");
    document.body.append(probe);
    const read = (token: string): string => {
      probe.style.backgroundColor = `var(${token})`;
      return getComputedStyle(probe).backgroundColor;
    };
    const glass = document.documentElement.dataset.theme?.startsWith("glass") === true;
    const resolved = {
      accent: read("--accent-primary"),
      focus: read("--focus-ring-color"),
      navAccent: read("--nav-accent"),
      navActive: read("--nav-active-bg"),
      highlight: glass ? read("--glass-highlight") : read("--focus-ring-color"),
      // Glass panes are translucent over a wallpaper; their opaque stand-in is the fair surface.
      surface: glass ? read("--glass-pane-solid") : read("--bg-canvas"),
    };
    probe.remove();
    return resolved;
  });
}

function luminance(rgb: string): number {
  const [r = 0, g = 0, b = 0] = (rgb.match(/[\d.]+/g) ?? []).slice(0, 3).map(Number);
  const channel = (value: number): number => {
    const c = value / 255;
    return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b);
}

function contrast(a: string, b: string): number {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return ((hi ?? 0) + 0.05) / ((lo ?? 0) + 0.05);
}

test.describe("Theme tokens", () => {
  test.beforeEach(async ({ request }) => {
    await resetE2eServer(request);
  });

  for (const theme of THEMES) {
    test(`${theme}: one accent, a visible focus ring, one active nav colour`, async ({ page }) => {
      await page.addInitScript((name) => {
        window.localStorage.setItem("uggla.theme", name);
      }, theme);
      await page.setViewportSize({ width: 1440, height: 900 });
      await openApp(page);
      await expect(page.locator("html")).toHaveAttribute("data-theme", theme);

      const want = EXPECTED[theme];
      const got = await resolveTokens(page);

      expect(got.accent, "--accent-primary").toBe(paint(want.accent));
      expect(got.focus, "--focus-ring-color").toBe(paint(want.focus));
      expect(got.navAccent, "--nav-accent").toBe(paint(want.navAccent));
      expect(got.navActive, "--nav-active-bg").toBe(paint(want.navActive));
      // The glass highlight and the focus ring are the same colour: no second accent system.
      expect(got.highlight, "glass highlight and focus ring agree").toBe(got.focus);
      // WCAG 1.4.11: a focus indicator needs 3:1 against what it sits on.
      expect(contrast(got.focus, got.surface), "focus ring contrast").toBeGreaterThanOrEqual(3);
    });
  }
});
