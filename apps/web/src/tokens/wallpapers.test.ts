import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { darkestMix, luminance } from "./glassContrast";
import {
  DEFAULT_WALLPAPER,
  isWallpaperChoice,
  sceneFor,
  WALLPAPER_IDS,
  wallpaperCorners,
  wallpaperStylesheet,
  WALLPAPERS,
  type Rgb,
} from "./wallpapers";

describe("wallpapers", () => {
  it("has a picture for every id, and Lagoon is the default", () => {
    expect(WALLPAPERS.map((w) => w.id)).toEqual([...WALLPAPER_IDS]);
    expect(WALLPAPER_IDS.length).toBeGreaterThanOrEqual(5);
    expect(DEFAULT_WALLPAPER).toBe("lagoon");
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
});
