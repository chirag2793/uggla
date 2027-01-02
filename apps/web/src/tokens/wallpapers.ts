/**
 * The wallpaper behind the glass themes: one scene for light and one for dark, drawn in CSS only
 * as soft glows (radial gradients) over a base gradient. This module is the one source for it.
 * `src/tokens/wallpapers.css` is generated from it (`pnpm wallpapers:css`), and
 * src/tokens/wallpapers.test.ts checks that the stylesheet is up to date and that text on the
 * glass keeps 4.5:1 over every colour the wallpaper can paint.
 *
 * Why the colours can be checked exactly: every pixel is a mix of the base colours and the glow
 * colours (a glow fades from its colour to transparent, and CSS mixes premultiplied colours). So
 * the colours the wallpaper can paint all lie inside one convex shape in RGB, whose corners
 * `wallpaperCorners` lists. A pane of glass over it mixes the pane colour in, which keeps the
 * shape convex. Contrast then only has to be checked at the darkest and brightest colour of that
 * shape (see glassContrast.ts).
 */

export type GlassTone = "light" | "dark";

/** A soft round glow: its colour at the centre, fading to transparent. */
export interface WallpaperGlow {
  /** Centre, in percent of the page. */
  readonly x: number;
  readonly y: number;
  /** Size of the glow's ellipse, in rem. */
  readonly width: number;
  readonly height: number;
  /** #rrggbb */
  readonly color: string;
  /** The glow's opacity at its centre, 0 to 1. */
  readonly alpha: number;
  /** Where the glow has faded out, in percent of its ellipse. */
  readonly fade: number;
}

export interface WallpaperScene {
  /** The base gradient's angle in degrees, and its stops (#rrggbb at percent). */
  readonly angle: number;
  readonly stops: readonly (readonly [string, number])[];
  /** Painted from the top down: the first glow sits above the others. */
  readonly glows: readonly WallpaperGlow[];
  /** One plain colour for the wallpaper, used with reduced transparency and while it loads. */
  readonly solid: string;
}

export const LIGHT_SCENE: WallpaperScene = {
  angle: 160,
  stops: [
    ["#e6e7e9", 0],
    ["#f3f3f4", 52],
    ["#dedfe1", 100],
  ],
  glows: [
    { x: 8, y: 12, width: 62, height: 46, color: "#4cc4dc", alpha: 0.28, fade: 80 },
    { x: 90, y: 35, width: 60, height: 48, color: "#87d5e4", alpha: 0.3, fade: 80 },
    { x: 55, y: 105, width: 64, height: 42, color: "#4cc4dc", alpha: 0.22, fade: 80 },
    { x: 35, y: 18, width: 48, height: 34, color: "#ffffff", alpha: 0.95, fade: 78 },
    { x: 4, y: 78, width: 60, height: 46, color: "#aeb2b7", alpha: 0.85, fade: 78 },
    { x: 94, y: 30, width: 54, height: 46, color: "#b6b9bd", alpha: 0.8, fade: 78 },
    { x: 64, y: 108, width: 58, height: 38, color: "#ffffff", alpha: 0.9, fade: 78 },
  ],
  solid: "#ececee",
};

export const DARK_SCENE: WallpaperScene = {
  angle: 160,
  stops: [
    ["#0a111d", 0],
    ["#0c121d", 52],
    ["#080e18", 100],
  ],
  glows: [
    { x: 8, y: 12, width: 62, height: 46, color: "#4cc4dc", alpha: 0.25, fade: 80 },
    { x: 90, y: 35, width: 60, height: 48, color: "#4496a9", alpha: 0.3, fade: 80 },
    { x: 55, y: 105, width: 64, height: 42, color: "#4cc4dc", alpha: 0.22, fade: 80 },
    { x: 8, y: 8, width: 56, height: 42, color: "#718096", alpha: 0.65, fade: 78 },
    { x: 90, y: 34, width: 54, height: 46, color: "#657387", alpha: 0.6, fade: 78 },
    { x: 54, y: 108, width: 62, height: 42, color: "#7b899c", alpha: 0.55, fade: 78 },
  ],
  solid: "#09111e",
};

export function sceneFor(tone: GlassTone): WallpaperScene {
  return tone === "dark" ? DARK_SCENE : LIGHT_SCENE;
}

export type Rgb = readonly [number, number, number];

export function hexToRgb(hex: string): Rgb {
  const m = /^#([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})$/i.exec(hex);
  if (!m) {
    throw new Error(`not a #rrggbb colour: ${hex}`);
  }
  return [parseInt(m[1] ?? "0", 16), parseInt(m[2] ?? "0", 16), parseInt(m[3] ?? "0", 16)];
}

/** `top` at `alpha` over `under`. */
export function mixRgb(top: Rgb, alpha: number, under: Rgb): Rgb {
  return [
    top[0] * alpha + under[0] * (1 - alpha),
    top[1] * alpha + under[1] * (1 - alpha),
    top[2] * alpha + under[2] * (1 - alpha),
  ];
}

/**
 * The corners of the convex shape holding every colour the scene can paint. Each glow, at any
 * strength from none to its full alpha, mixes its colour into whatever lies under it, so it adds
 * one mixed corner for every corner below it.
 */
export function wallpaperCorners(scene: WallpaperScene): Rgb[] {
  let corners: Rgb[] = scene.stops.map(([hex]) => hexToRgb(hex));
  for (const glow of [...scene.glows].reverse()) {
    const color = hexToRgb(glow.color);
    corners = [...corners, ...corners.map((c) => mixRgb(color, glow.alpha, c))];
  }
  return corners;
}

const rgba = (hex: string, alpha: number): string => {
  const [r, g, b] = hexToRgb(hex);
  return `rgb(${String(r)} ${String(g)} ${String(b)} / ${String(alpha)})`;
};

/** The CSS `background-image` value for a scene. */
export function sceneCss(scene: WallpaperScene): string {
  const layers = [
    ...scene.glows.map(
      (g) =>
        `radial-gradient(${String(g.width)}rem ${String(g.height)}rem at ${String(g.x)}% ${String(g.y)}%, ${rgba(g.color, g.alpha)}, transparent ${String(g.fade)}%)`,
    ),
    `linear-gradient(${String(scene.angle)}deg, ${scene.stops.map(([c, at]) => `${c} ${String(at)}%`).join(", ")})`,
  ];
  return layers.join(",\n    ");
}

/** The whole generated stylesheet. */
export function wallpaperStylesheet(): string {
  const rule = (tone: GlassTone): string => {
    const scene = sceneFor(tone);
    return `:root[data-theme="glass-${tone}"] {
  --glass-scene:
    ${sceneCss(scene)};
  --glass-scene-solid: ${scene.solid};
}
`;
  };
  return [
    "/* Generated from src/tokens/wallpapers.ts by `pnpm wallpapers:css`. Do not edit by hand. */\n",
    rule("light"),
    rule("dark"),
  ].join("\n");
}
