import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { ANY_PICTURE, darkestMix, luminance, through, worstContrast } from "./glassContrast";
import {
  CUSTOM_CLEAREST,
  CUSTOM_WALLPAPER,
  DEFAULT_WALLPAPER,
  DUSK,
  hexToRgb,
  mixRgb,
  isWallpaperChoice,
  sceneFor,
  WALLPAPER_IDS,
  wallpaperById,
  wallpaperCorners,
  wallpaperStylesheet,
  WALLPAPERS,
  type GlassTone,
  type Rgb,
  type WallpaperChoice,
} from "./wallpapers";

type WallpaperCase = readonly [GlassTone, WallpaperChoice];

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

describe("wallpapers", () => {
  it("has a picture for every id, and the soft gradient is the default", () => {
    expect(WALLPAPERS.map((w) => w.id)).toEqual([...WALLPAPER_IDS]);
    expect(WALLPAPER_IDS.length).toBeGreaterThanOrEqual(5);
    expect(DEFAULT_WALLPAPER).toBe("soft");
    expect(isWallpaperChoice("custom")).toBe(true);
    expect(isWallpaperChoice("nope")).toBe(false);
  });

  it("keeps src/tokens/wallpapers.css in step with wallpapers.ts (run pnpm wallpapers:css)", () => {
    expect(readFileSync("src/tokens/wallpapers.css", "utf8")).toBe(wallpaperStylesheet());
  });

  it("finds the darkest colour a wallpaper can show", () => {
    // Random mixes of the wallpaper's hull corners are never darker than the darkest found.
    for (const wallpaper of WALLPAPERS) {
      for (const tone of ["light", "dark"] as const) {
        const { scene, dusk } = sceneFor(wallpaper, tone);
        const corners = wallpaperCorners(scene, dusk);
        const darkest = darkestMix(corners);
        let seed = 7;
        const random = (): number => {
          seed = (seed * 16807) % 2147483647;
          return seed / 2147483647;
        };
        for (let i = 0; i < 400; i += 1) {
          const weights = corners.map(() => random() ** 3);
          const total = weights.reduce((a, b) => a + b, 0);
          const mean = [0, 1, 2].map((c) =>
            corners.reduce(
              (sum, corner, k) => sum + (corner[c] ?? 0) * ((weights[k] ?? 0) / total),
              0,
            ),
          ) as unknown as Rgb;
          expect(luminance(mean)).toBeGreaterThanOrEqual(darkest - 1e-6);
        }
      }
    }
  });

  // The sign-in page uses its own palette (src/tokens/login.css), on the frame pane and the
  // stronger card pane.
  const tokens = readFileSync("src/tokens/tokens.css", "utf8");
  const login = readFileSync("src/tokens/login.css", "utf8");
  const loginText = [
    "--login-navy",
    "--login-ink",
    "--login-teal-ink",
    "--login-text-2",
    "--login-text-3",
    "--login-muted",
  ];
  const cases = (["light", "dark"] as GlassTone[]).flatMap((tone) => [
    ...WALLPAPERS.map((wallpaper) => [tone, wallpaper.id] as WallpaperCase),
    [tone, CUSTOM_WALLPAPER] as WallpaperCase,
  ]);

  it.each(cases)("keeps the sign-in text at 4.5:1 in glass %s over %s", (tone, id) => {
    const theme = `[data-theme="glass-${tone}"]`;
    const tint =
      "#" +
      tokenIn(tokens, theme, "--glass-tint")
        .split(" ")
        .map((part) => Number(part).toString(16).padStart(2, "0"))
        .join("");
    // At the clearest glass: Glass strength all the way up. A picture of the person's own may
    // hold any colour, under the dusk wash in glass dark, and has its own floor.
    let alpha: number;
    let wall: Rgb[];
    if (id === CUSTOM_WALLPAPER) {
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
    const panes = {
      frame: through(tint, alpha, wall),
      card: through(tint, (1 + alpha) / 2, wall),
    };
    const palette =
      tone === "dark"
        ? '[data-theme="dark"] .signin,\n[data-theme="glass-dark"] .signin'
        : ".signin";
    for (const name of loginText) {
      let text: string;
      try {
        text = tokenIn(login, `[data-theme="glass-${tone}"] .signin`, name, true);
      } catch {
        text = tokenIn(login, palette, name);
      }
      for (const [pane, colours] of Object.entries(panes)) {
        expect(worstContrast(text, colours), `${name} on the ${pane}`).toBeGreaterThanOrEqual(4.5);
      }
    }
  });
});
