import { expect, test, type Page } from "@playwright/test";
import { openApp, resetE2eServer } from "./helpers.ts";

/**
 * One source of truth per theme and look. src/tokens/tokens.css sets the accent, the focus ring
 * and the active sidebar item; polish.css is imported after it and used to set them again, so the
 * default look rendered navy buttons next to a blue glass highlight. This reads what the browser
 * resolves, for every theme and every look, so a second writer cannot come back unnoticed.
 */
const THEMES = ["light", "dark", "glass-light", "glass-dark"] as const;
type Theme = (typeof THEMES)[number];
const LOOKS = ["arctic", "obsidian", "fjord", "iris"] as const;
type Look = (typeof LOOKS)[number];

interface Expected {
  readonly accent: string;
  readonly focus: string;
  readonly navAccent: string;
  /** The active sidebar item: a solid colour, or the translucent one a glass theme uses. */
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

const GLASS_ACTIVE: Record<Look, { light: string; dark: string }> = {
  arctic: { light: "255 255 255 / 0.85", dark: "226 238 252 / 0.11" },
  obsidian: { light: "255 255 255 / 0.88", dark: "236 240 248 / 0.12" },
  fjord: { light: "255 255 255 / 0.86", dark: "218 247 244 / 0.11" },
  iris: { light: "255 255 255 / 0.86", dark: "232 228 255 / 0.11" },
};

const PLAIN: Record<Look, { light: Expected; dark: Expected }> = {
  arctic: {
    light: { accent: "#1a56db", focus: "#1a56db", navAccent: "#0a6784", navActive: "#d5e8ef" },
    dark: { accent: "#60a5fa", focus: "#60a5fa", navAccent: "#60a5fa", navActive: "#132a4a" },
  },
  obsidian: {
    light: { accent: "#18181b", focus: "#4f46e5", navAccent: "#4f46e5", navActive: "#ebeff5" },
    dark: { accent: "#e4e4e7", focus: "#818cf8", navAccent: "#818cf8", navActive: "#20232f" },
  },
  fjord: {
    light: { accent: "#0a6e75", focus: "#0a6e75", navAccent: "#0a6e75", navActive: "#e1f2f1" },
    dark: { accent: "#2dd4bf", focus: "#2dd4bf", navAccent: "#2dd4bf", navActive: "#0d363b" },
  },
  iris: {
    light: { accent: "#5b46f6", focus: "#5b46f6", navAccent: "#5b46f6", navActive: "#ece9fe" },
    dark: { accent: "#a594ff", focus: "#a594ff", navAccent: "#a594ff", navActive: "#251e54" },
  },
};

function expectedFor(theme: Theme, look: Look): Expected {
  const dark = theme.endsWith("dark");
  const base = PLAIN[look][dark ? "dark" : "light"];
  if (!theme.startsWith("glass")) {
    return base;
  }
  // Glass light's blue is a shade deeper than the plain theme's: #1a56db is 4.47:1 over the orchid
  // wallpaper at the clearest glass, and text needs 4.5:1.
  if (theme === "glass-light" && look === "arctic") {
    return {
      ...base,
      accent: "#1749c2",
      focus: "#1749c2",
      navActive: GLASS_ACTIVE[look].light,
    };
  }
  return { ...base, navActive: GLASS_ACTIVE[look][dark ? "dark" : "light"] };
}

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

test.describe("Theme and look tokens", () => {
  test.beforeEach(async ({ request }) => {
    await resetE2eServer(request);
  });

  for (const theme of THEMES) {
    for (const look of LOOKS) {
      test(`${theme} × ${look}: one accent, a visible focus ring, one active nav colour`, async ({
        page,
      }) => {
        await page.addInitScript(
          ([t, l]) => {
            window.localStorage.setItem("uggla.theme", t ?? "");
            window.localStorage.setItem("uggla.look", l ?? "");
          },
          [theme, look],
        );
        await page.setViewportSize({ width: 1440, height: 900 });
        await openApp(page);
        await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
        await expect(page.locator("html")).toHaveAttribute("data-look", look);

        const want = expectedFor(theme, look);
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
  }
});
