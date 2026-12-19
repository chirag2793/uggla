import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { ANY_PICTURE, contrastRatio, luminance, through, worstContrast } from "./glassContrast";
import {
  CUSTOM_CLEAREST,
  CUSTOM_WALLPAPER,
  DUSK,
  hexToRgb,
  mixRgb,
  sceneFor,
  wallpaperById,
  wallpaperCorners,
  WALLPAPERS,
  type GlassTone,
  type Rgb,
  type WallpaperChoice,
} from "./wallpapers";

/*
 * Contrast of the sign-in page in the glass themes. The brand, the intro and the footer are panes
 * of glass at the theme's clearest (Glass strength all the way up), and the card is the thicker
 * pane halfway between that and solid. Every check takes the worst colour the wallpaper can show
 * through the pane, so it holds over every built-in wallpaper and over a picture of one's own.
 *
 * - Text: 4.5:1 on every pane it can sit on.
 * - Input borders and the focus ring: 3:1 (WCAG 1.4.11) against the field and against the card.
 * - The chips that stay solid (labels, badges, buttons): 4.5:1 on their own fill.
 */

type WallpaperCase = readonly [GlassTone, WallpaperChoice];

const tokens = readFileSync("src/tokens/tokens.css", "utf8");
const login = readFileSync("src/tokens/login.css", "utf8");

/**
 * The value of `name` in the blocks whose selector list ends with `selector`. With `alone`, only
 * blocks whose whole selector is `selector`.
 */
function tokenIn(css: string, selector: string, name: string, alone = false): string {
  for (
    let start = css.indexOf(`${selector} {`);
    start >= 0;
    start = css.indexOf(`${selector} {`, start + 1)
  ) {
    if (alone && css.slice(0, start).trimEnd().endsWith(",")) continue;
    const body = css.slice(start, css.indexOf("}", start));
    const at = body.indexOf(` ${name}:`);
    if (at >= 0) return body.slice(at + name.length + 2, body.indexOf(";", at)).trim();
  }
  throw new Error(`${name} is not set for ${selector}`);
}

/** A sign-in colour as glass light or glass dark sees it: its own block, else the base palette. */
function loginToken(tone: GlassTone, name: string): string {
  try {
    return tokenIn(login, `[data-theme="glass-${tone}"] .signin`, name, true);
  } catch {
    const palette =
      tone === "dark"
        ? '[data-theme="dark"] .signin,\n[data-theme="glass-dark"] .signin'
        : ".signin";
    return tokenIn(login, palette, name);
  }
}

/** `var(--palette-x)` becomes the hex it names in tokens.css, so the maths still runs on a colour. */
function paletteHex(value: string): string {
  const ref = /^var\((--palette-[a-z-]+)\)$/.exec(value);
  if (!ref?.[1]) return value;
  const at = tokens.indexOf(`  ${ref[1]}: `);
  const found =
    at < 0 ? undefined : /#[0-9a-f]{6}/i.exec(tokens.slice(at, tokens.indexOf(";", at)));
  if (!found) throw new Error(`${ref[1]} is not defined in tokens.css`);
  return found[0];
}

function hex(name: string, tone: GlassTone): string {
  const value = paletteHex(loginToken(tone, name));
  expect(value, `${name} in glass ${tone}`).toMatch(/^#[0-9a-f]{6}$/i);
  return value;
}

function ratio(a: string, b: string): number {
  return contrastRatio(luminance(hexToRgb(a)), luminance(hexToRgb(b)));
}

/** The colours a pane can show in glass `tone` over wallpaper `id`, at the clearest glass. */
function panes(tone: GlassTone, id: WallpaperChoice): { panel: Rgb[]; card: Rgb[] } {
  const theme = `[data-theme="glass-${tone}"]`;
  const tint =
    "#" +
    tokenIn(tokens, theme, "--glass-tint")
      .split(" ")
      .map((part) => Number(part).toString(16).padStart(2, "0"))
      .join("");
  let alpha: number;
  let wall: Rgb[];
  if (id === CUSTOM_WALLPAPER) {
    // A picture of the person's own may hold any colour, under the dusk wash in glass dark.
    alpha = CUSTOM_CLEAREST[tone];
    wall =
      tone === "dark"
        ? ANY_PICTURE.map((c) => mixRgb(hexToRgb(DUSK.color), DUSK.alpha, c))
        : [...ANY_PICTURE];
  } else {
    alpha = Number(tokenIn(tokens, theme, "--glass-clearest"));
    const { scene, dusk } = sceneFor(wallpaperById(id), tone);
    wall = wallpaperCorners(scene, dusk);
  }
  return { panel: through(tint, alpha, wall), card: through(tint, (1 + alpha) / 2, wall) };
}

const tones: GlassTone[] = ["light", "dark"];
const cases = tones.flatMap((tone) => [
  ...WALLPAPERS.map((wallpaper) => [tone, wallpaper.id] as WallpaperCase),
  [tone, CUSTOM_WALLPAPER] as WallpaperCase,
]);

// Text that sits straight on a pane: headings, body copy, links and hints.
const paneText = [
  "--login-navy",
  "--login-ink",
  "--login-teal",
  "--login-teal-ink",
  "--login-text-2",
  "--login-text-3",
  "--login-muted",
];

describe("sign-in contrast in the glass themes", () => {
  it.each(cases)("keeps the sign-in text at 4.5:1 in glass %s over %s", (tone, id) => {
    for (const name of paneText) {
      const text = hex(name, tone);
      for (const [pane, colours] of Object.entries(panes(tone, id))) {
        expect(worstContrast(text, colours), `${name} on the ${pane}`).toBeGreaterThanOrEqual(4.5);
      }
    }
  });

  it.each(cases)(
    "keeps the input border and the focus ring at 3:1 in glass %s over %s",
    (tone, id) => {
      const { card } = panes(tone, id);
      for (const name of ["--login-input-border", "--login-teal"]) {
        const line = hex(name, tone);
        expect(worstContrast(line, card), `${name} on the card`).toBeGreaterThanOrEqual(3);
      }
    },
  );

  it.each(tones)("keeps the field's border and focus at 3:1 in glass %s", (tone) => {
    const field = hex("--login-field", tone);
    for (const name of ["--login-input-border", "--login-teal", "--login-danger-ink"]) {
      expect(ratio(hex(name, tone), field), `${name} on the field`).toBeGreaterThanOrEqual(3);
    }
  });

  it.each(tones)("keeps text on the solid chips at 4.5:1 in glass %s", (tone) => {
    const field = hex("--login-field", tone);
    const pairs: [string, string][] = [
      // Typed text and the approval example, which sit on the field colour.
      ["--login-navy", "--login-field"],
      ["--login-ink", "--login-field"],
      ["--login-text-3", "--login-field"],
      ["--login-muted", "--login-field"],
      ["--login-teal", "--login-field"],
      ["--login-teal-ink", "--login-eyebrow"],
      ["--login-mint-ink", "--login-mint"],
      ["--login-danger-ink", "--login-danger-bg"],
      ["--login-amber-ink", "--login-amber-bg"],
      ["--login-button-text", "--login-button"],
      ["--login-on-teal", "--login-teal"],
      ["--login-ink", "--login-surface"],
    ];
    for (const [text, fill] of pairs) {
      const back = fill === "--login-field" ? field : hex(fill, tone);
      expect(ratio(hex(text, tone), back), `${text} on ${fill}`).toBeGreaterThanOrEqual(4.5);
    }
  });

  it("gives each glass theme its own sign-in colours", () => {
    for (const tone of tones) {
      const own = `[data-theme="glass-${tone}"] .signin`;
      for (const name of ["--login-field", "--login-input-border", "--login-muted"]) {
        expect(() => tokenIn(login, own, name, true), `${name} in glass ${tone}`).not.toThrow();
      }
    }
  });

  it("puts every text block outside the card on a pane, the note under the card included", () => {
    const glass = readFileSync("src/styles/glass.css", "utf8");
    const panes = /\[data-theme\^="glass"\]\s*:is\(([^)]*\.signin__card[^)]*)\)\s*\{/.exec(glass);
    expect(panes, "the sign-in pane rule in glass.css").not.toBeNull();
    const listed = (panes?.[1] ?? "").split(",").map((name) => name.trim());
    // The blocks with text that sit straight on the wallpaper in SignInPage.tsx.
    for (const block of [
      ".signin__brand",
      ".signin__intro",
      ".signin__card",
      ".signin__note",
      ".signin__footer",
    ]) {
      expect(listed, block).toContain(block);
    }
  });
});
