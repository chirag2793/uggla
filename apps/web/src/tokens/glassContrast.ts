import { hexToRgb, mixRgb, type Rgb } from "./wallpapers";

/** WCAG relative luminance of an sRGB colour with channels 0 to 255. */
export function luminance(rgb: Rgb): number {
  const lin = (v: number): number => {
    const c = v / 255;
    return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * lin(rgb[0]) + 0.7152 * lin(rgb[1]) + 0.0722 * lin(rgb[2]);
}

export function contrastRatio(a: number, b: number): number {
  return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
}

function gradient(rgb: Rgb): Rgb {
  const d = (v: number): number => {
    const c = v / 255;
    return c <= 0.04045 ? 1 / 12.92 : (2.4 / 1.055) * ((c + 0.055) / 1.055) ** 1.4;
  };
  return [0.2126 * d(rgb[0]), 0.7152 * d(rgb[1]), 0.0722 * d(rgb[2])];
}

/**
 * The darkest luminance of any mix of `corners`. Luminance is convex in sRGB, so its least
 * value inside the shape can lie between corners; Frank-Wolfe steps walk there.
 */
export function darkestMix(corners: readonly Rgb[]): number {
  let x: Rgb = corners.reduce((best, c) => (luminance(c) < luminance(best) ? c : best));
  const along = (from: Rgb, to: Rgb, t: number): Rgb => mixRgb(to, t, from);
  for (let step = 0; step < 300; step += 1) {
    const g = gradient(x);
    let target = x;
    let slope = 0;
    for (const c of corners) {
      const s = g[0] * (c[0] - x[0]) + g[1] * (c[1] - x[1]) + g[2] * (c[2] - x[2]);
      if (s < slope) {
        slope = s;
        target = c;
      }
    }
    if (slope > -1e-12) {
      break;
    }
    // Ternary search for the best point on the segment; luminance is convex along it.
    let lo = 0;
    let hi = 1;
    for (let i = 0; i < 60; i += 1) {
      const m1 = lo + (hi - lo) / 3;
      const m2 = hi - (hi - lo) / 3;
      if (luminance(along(x, target, m1)) < luminance(along(x, target, m2))) {
        hi = m2;
      } else {
        lo = m1;
      }
    }
    x = along(x, target, (lo + hi) / 2);
  }
  return luminance(x);
}

/** The brightest luminance of any mix of `corners`: a convex function peaks at a corner. */
export function brightestMix(corners: readonly Rgb[]): number {
  return Math.max(...corners.map(luminance));
}

/** Every corner seen through a layer of `color` at `alpha`. */
export function through(color: string, alpha: number, corners: readonly Rgb[]): Rgb[] {
  const layer = hexToRgb(color);
  return corners.map((c) => mixRgb(layer, alpha, c));
}

/**
 * The lowest contrast `text` can get over any mix of `corners`: at the darkest or the brightest
 * backdrop, or 1 when the backdrop can match the text's own luminance.
 */
export function worstContrast(text: string, corners: readonly Rgb[]): number {
  const ink = luminance(hexToRgb(text));
  const darkest = darkestMix(corners);
  const brightest = brightestMix(corners);
  if (darkest <= ink && ink <= brightest) {
    return 1;
  }
  return Math.min(contrastRatio(ink, darkest), contrastRatio(ink, brightest));
}

/** Every colour at all: the corners of the RGB cube, for a picture we know nothing about. */
export const ANY_PICTURE: readonly Rgb[] = [0, 255].flatMap((r) =>
  [0, 255].flatMap((g) => [0, 255].map((b): Rgb => [r, g, b])),
);
