/**
 * The wallpapers behind the glass themes.
 *
 * Each wallpaper is drawn in CSS only: soft glows (radial gradients) over a pale base gradient.
 * This module is the one source for them. `src/tokens/wallpapers.css` is generated from it
 * (`pnpm wallpapers:css`), and src/tokens/wallpapers.test.ts checks that the stylesheet is up to
 * date and that text on the glass keeps 4.5:1 over every colour a wallpaper can paint.
 *
 * Why the colours can be checked exactly: every pixel of a wallpaper is a mix of its base colours
 * and its glow colours (a glow fades from its colour to transparent, and CSS mixes premultiplied
 * colours). So the colours a wallpaper can paint all lie inside one convex shape in RGB, whose
 * corners `wallpaperCorners` lists. A pane of glass over it mixes the pane colour in, which keeps
 * the shape convex. Contrast then only has to be checked at the darkest and brightest colour
 * of that shape (see glassContrast.ts).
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

export interface Wallpaper {
  readonly id: WallpaperId;
  readonly light: WallpaperScene;
  /** Its own dark scene. Without one, glass dark shows the light scene under DUSK. */
  readonly dark?: WallpaperScene;
}

export const WALLPAPER_IDS = [
  "arctic",
  "obsidian",
  "fjord",
  "iris",
  "daybreak",
  "meadow",
  "orchid",
  "borealis",
  "soft",
] as const;

export type WallpaperId = (typeof WALLPAPER_IDS)[number];

/** The wallpaper someone gets until they pick one. */
export const DEFAULT_WALLPAPER: WallpaperId = "arctic";

/** A wallpaper the person added themselves; it lives in this browser only (IndexedDB). */
export const CUSTOM_WALLPAPER = "custom";

export type WallpaperChoice = WallpaperId | typeof CUSTOM_WALLPAPER;

/**
 * Glass dark dims a bright wallpaper with this navy wash, so the light text on dark glass keeps
 * its contrast while the colours still show through. The same wash goes over your own picture.
 */
export const DUSK = { color: "#08182a", alpha: 0.66 } as const;

export const WALLPAPER_ATTRIBUTE = "data-wallpaper";

export const WALLPAPERS: readonly Wallpaper[] = [
  {
    id: "arctic",
    light: {
      angle: 160,
      stops: [
        ["#eef4fa", 0],
        ["#f5f9fd", 55],
        ["#e7eff9", 100],
      ],
      glows: [
        { x: 38, y: 50, width: 34, height: 24, color: "#ffffff", alpha: 0.55, fade: 70 },
        { x: 10, y: 6, width: 56, height: 40, color: "#7dd3fc", alpha: 0.44, fade: 64 },
        { x: 92, y: 14, width: 46, height: 36, color: "#93c5fd", alpha: 0.38, fade: 62 },
        { x: 64, y: 108, width: 62, height: 44, color: "#c7d2fe", alpha: 0.36, fade: 62 },
      ],
      solid: "#eef4fa",
    },
    dark: {
      angle: 160,
      stops: [
        ["#08101d", 0],
        ["#0b1628", 52],
        ["#071222", 100],
      ],
      glows: [
        { x: 8, y: 4, width: 58, height: 42, color: "#1d4ed8", alpha: 0.34, fade: 64 },
        { x: 92, y: 14, width: 46, height: 36, color: "#0284c7", alpha: 0.28, fade: 60 },
        { x: 56, y: 112, width: 64, height: 46, color: "#3b82f6", alpha: 0.2, fade: 62 },
      ],
      solid: "#09111e",
    },
  },
  {
    id: "obsidian",
    light: {
      angle: 165,
      stops: [
        ["#f4f5f8", 0],
        ["#f8f9fb", 55],
        ["#eceff4", 100],
      ],
      glows: [
        { x: 35, y: 48, width: 32, height: 24, color: "#ffffff", alpha: 0.55, fade: 70 },
        { x: 10, y: 8, width: 52, height: 38, color: "#cbd5e1", alpha: 0.44, fade: 64 },
        { x: 90, y: 16, width: 44, height: 34, color: "#a5b4fc", alpha: 0.26, fade: 62 },
        { x: 58, y: 108, width: 60, height: 42, color: "#94a3b8", alpha: 0.28, fade: 62 },
      ],
      solid: "#f2f4f7",
    },
    dark: {
      angle: 165,
      stops: [
        ["#090c12", 0],
        ["#0f131b", 52],
        ["#080b10", 100],
      ],
      glows: [
        { x: 8, y: 6, width: 58, height: 42, color: "#334155", alpha: 0.36, fade: 64 },
        { x: 92, y: 14, width: 44, height: 34, color: "#4f46e5", alpha: 0.22, fade: 60 },
        { x: 54, y: 112, width: 64, height: 46, color: "#1e293b", alpha: 0.3, fade: 62 },
      ],
      solid: "#0b0e14",
    },
  },
  {
    id: "fjord",
    light: {
      angle: 160,
      stops: [
        ["#eaf5f4", 0],
        ["#f2f9f9", 54],
        ["#e6f2f6", 100],
      ],
      glows: [
        { x: 38, y: 52, width: 30, height: 22, color: "#ffffff", alpha: 0.5, fade: 70 },
        { x: 8, y: 4, width: 56, height: 40, color: "#2dd4bf", alpha: 0.42, fade: 64 },
        { x: 92, y: 14, width: 46, height: 36, color: "#38bdf8", alpha: 0.34, fade: 60 },
        { x: 62, y: 110, width: 62, height: 44, color: "#0e9aa7", alpha: 0.24, fade: 62 },
      ],
      solid: "#edf6f5",
    },
    dark: {
      angle: 160,
      stops: [
        ["#061519", 0],
        ["#091e24", 52],
        ["#06171e", 100],
      ],
      glows: [
        { x: 8, y: 4, width: 58, height: 42, color: "#0d9488", alpha: 0.36, fade: 64 },
        { x: 92, y: 12, width: 46, height: 36, color: "#0284c7", alpha: 0.26, fade: 60 },
        { x: 54, y: 114, width: 64, height: 46, color: "#14b8a6", alpha: 0.2, fade: 62 },
      ],
      solid: "#07171c",
    },
  },
  {
    id: "iris",
    light: {
      angle: 158,
      stops: [
        ["#f3f1fc", 0],
        ["#f8f7fe", 55],
        ["#edf1ff", 100],
      ],
      glows: [
        { x: 38, y: 50, width: 32, height: 22, color: "#ffffff", alpha: 0.52, fade: 70 },
        { x: 10, y: 6, width: 54, height: 40, color: "#a78bfa", alpha: 0.42, fade: 64 },
        { x: 92, y: 16, width: 44, height: 34, color: "#818cf8", alpha: 0.34, fade: 60 },
        { x: 58, y: 110, width: 60, height: 44, color: "#93c5fd", alpha: 0.32, fade: 62 },
      ],
      solid: "#f4f2fc",
    },
    dark: {
      angle: 158,
      stops: [
        ["#0c0d1c", 0],
        ["#121329", 52],
        ["#0b0e20", 100],
      ],
      glows: [
        { x: 8, y: 4, width: 58, height: 42, color: "#6d28d9", alpha: 0.34, fade: 64 },
        { x: 92, y: 14, width: 46, height: 36, color: "#4f46e5", alpha: 0.28, fade: 60 },
        { x: 54, y: 114, width: 64, height: 46, color: "#8b5cf6", alpha: 0.2, fade: 62 },
      ],
      solid: "#0d0e1e",
    },
  },
  {
    id: "daybreak",
    light: {
      angle: 150,
      stops: [
        ["#fff3e8", 0],
        ["#ffeef1", 50],
        ["#fff7de", 100],
      ],
      glows: [
        { x: 12, y: 8, width: 50, height: 38, color: "#ff9a74", alpha: 0.5, fade: 62 },
        { x: 88, y: 18, width: 44, height: 34, color: "#ff7ea6", alpha: 0.42, fade: 60 },
        { x: 50, y: 108, width: 64, height: 44, color: "#ffd25e", alpha: 0.55, fade: 62 },
        { x: 96, y: 92, width: 36, height: 30, color: "#c3a2ff", alpha: 0.35, fade: 60 },
      ],
      solid: "#fff1ea",
    },
  },
  {
    id: "meadow",
    light: {
      angle: 170,
      stops: [
        ["#f1fbe6", 0],
        ["#e9f9f3", 50],
        ["#f6fbe0", 100],
      ],
      glows: [
        { x: 6, y: 10, width: 50, height: 38, color: "#9fe35f", alpha: 0.5, fade: 62 },
        { x: 90, y: 6, width: 44, height: 34, color: "#ffe25c", alpha: 0.5, fade: 60 },
        { x: 70, y: 106, width: 60, height: 44, color: "#4fd49a", alpha: 0.45, fade: 62 },
        { x: 18, y: 96, width: 40, height: 30, color: "#82cdff", alpha: 0.38, fade: 60 },
      ],
      solid: "#eef9ec",
    },
  },
  {
    id: "orchid",
    light: {
      angle: 155,
      stops: [
        ["#f6efff", 0],
        ["#fdeff7", 50],
        ["#eef1ff", 100],
      ],
      glows: [
        { x: 10, y: 6, width: 52, height: 40, color: "#b088ff", alpha: 0.48, fade: 62 },
        { x: 92, y: 20, width: 44, height: 34, color: "#ff8acb", alpha: 0.42, fade: 60 },
        { x: 46, y: 110, width: 62, height: 44, color: "#86a4ff", alpha: 0.45, fade: 62 },
      ],
      solid: "#f5f0fd",
    },
  },
  {
    id: "borealis",
    light: {
      angle: 165,
      stops: [
        ["#ecf6ff", 0],
        ["#edfcf6", 50],
        ["#f4efff", 100],
      ],
      glows: [
        { x: 20, y: 0, width: 70, height: 26, color: "#52e3bb", alpha: 0.5, fade: 64 },
        { x: 86, y: 30, width: 40, height: 40, color: "#9f86ff", alpha: 0.42, fade: 60 },
        { x: 30, y: 104, width: 58, height: 42, color: "#62c2ff", alpha: 0.45, fade: 62 },
      ],
      solid: "#eef6fb",
    },
  },
  {
    // The gradient the glass themes shipped with: soft brand colours, and its own dark scene.
    id: "soft",
    light: {
      angle: 160,
      stops: [
        ["#f4f1ea", 0],
        ["#f9f7f2", 48],
        ["#edf3f2", 100],
      ],
      glows: [
        { x: 8, y: 0, width: 60, height: 42, color: "#0e9aa7", alpha: 0.32, fade: 62 },
        { x: 96, y: 12, width: 48, height: 36, color: "#f5b63d", alpha: 0.28, fade: 60 },
        { x: 55, y: 115, width: 64, height: 48, color: "#0b2239", alpha: 0.14, fade: 62 },
      ],
      solid: "#f4f1ea",
    },
    dark: {
      angle: 160,
      stops: [
        ["#0b2239", 0],
        ["#08192b", 52],
        ["#0a1f2e", 100],
      ],
      glows: [
        { x: 6, y: 0, width: 60, height: 42, color: "#0e9aa7", alpha: 0.38, fade: 62 },
        { x: 96, y: 10, width: 44, height: 34, color: "#ffc857", alpha: 0.2, fade: 60 },
        { x: 50, y: 115, width: 64, height: 48, color: "#0e9aa7", alpha: 0.18, fade: 62 },
      ],
      solid: "#0b2239",
    },
  },
];

export function isWallpaperId(value: unknown): value is WallpaperId {
  return WALLPAPER_IDS.some((id) => id === value);
}

export function isWallpaperChoice(value: unknown): value is WallpaperChoice {
  return value === CUSTOM_WALLPAPER || isWallpaperId(value);
}

export function wallpaperById(id: WallpaperId): Wallpaper {
  // SAFETY: WALLPAPERS holds one entry for every id in WALLPAPER_IDS (checked by its test).
  return WALLPAPERS.find((w) => w.id === id) as Wallpaper;
}

/** The scene a wallpaper paints in a tone, and whether DUSK dims it. */
export function sceneFor(
  wallpaper: Wallpaper,
  tone: GlassTone,
): {
  readonly scene: WallpaperScene;
  readonly dusk: boolean;
} {
  if (tone === "dark") {
    return wallpaper.dark
      ? { scene: wallpaper.dark, dusk: false }
      : { scene: wallpaper.light, dusk: true };
  }
  return { scene: wallpaper.light, dusk: false };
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
export function wallpaperCorners(scene: WallpaperScene, dusk: boolean): Rgb[] {
  let corners: Rgb[] = scene.stops.map(([hex]) => hexToRgb(hex));
  for (const glow of [...scene.glows].reverse()) {
    const color = hexToRgb(glow.color);
    corners = [...corners, ...corners.map((c) => mixRgb(color, glow.alpha, c))];
  }
  if (dusk) {
    const wash = hexToRgb(DUSK.color);
    corners = corners.map((c) => mixRgb(wash, DUSK.alpha, c));
  }
  return corners;
}

const rgba = (hex: string, alpha: number): string => {
  const [r, g, b] = hexToRgb(hex);
  return `rgb(${String(r)} ${String(g)} ${String(b)} / ${String(alpha)})`;
};

/** How wide the page the glows are sized for is, in rem; a preview scales them to its own width. */
const REFERENCE_WIDTH_REM = 90;

/**
 * The CSS `background-image` value for a scene. With `preview`, the glows are sized in container
 * units so a small swatch shows the same picture as the page, only smaller.
 */
export function sceneCss(scene: WallpaperScene, dusk: boolean, preview = false): string {
  const size = (rem: number): string =>
    preview ? `${String(+((rem / REFERENCE_WIDTH_REM) * 100).toFixed(2))}cqi` : `${String(rem)}rem`;
  const layers = [
    ...(dusk
      ? [`linear-gradient(${rgba(DUSK.color, DUSK.alpha)}, ${rgba(DUSK.color, DUSK.alpha)})`]
      : []),
    ...scene.glows.map(
      (g) =>
        `radial-gradient(${size(g.width)} ${size(g.height)} at ${String(g.x)}% ${String(g.y)}%, ${rgba(g.color, g.alpha)}, transparent ${String(g.fade)}%)`,
    ),
    `linear-gradient(${String(scene.angle)}deg, ${scene.stops.map(([c, at]) => `${c} ${String(at)}%`).join(", ")})`,
  ];
  return layers.join(",\n    ");
}

/** The solid colour of a scene in a tone: under DUSK it is dimmed like the rest. */
export function sceneSolid(scene: WallpaperScene, dusk: boolean): string {
  if (!dusk) {
    return scene.solid;
  }
  const [r, g, b] = mixRgb(hexToRgb(DUSK.color), DUSK.alpha, hexToRgb(scene.solid)).map((v) =>
    Math.round(v),
  );
  return `#${[r, g, b].map((v) => (v ?? 0).toString(16).padStart(2, "0")).join("")}`;
}

/**
 * The clearest the panes go over the person's own picture, whatever Glass strength says. A photo
 * can hold any colour, pure white included, so light glass has to stay nearly solid for text to
 * keep 4.5:1 over it; dark glass sees the picture under DUSK first.
 * src/__tests__/redesign.test.tsx checks both.
 */
export const CUSTOM_CLEAREST: Readonly<Record<GlassTone, number>> = { light: 0.87, dark: 0.64 };

/** The page's own variable that holds the person's picture, as `url("blob:...")`. */
export const CUSTOM_PICTURE_VARIABLE = "--glass-custom-picture";

function customBlock(tone: GlassTone): string {
  const soft = sceneFor(wallpaperById("soft"), tone);
  const layers = [
    ...(tone === "dark"
      ? [`linear-gradient(${rgba(DUSK.color, DUSK.alpha)}, ${rgba(DUSK.color, DUSK.alpha)})`]
      : []),
    // Until the picture has loaded from this browser's storage, the plain colour shows.
    `var(${CUSTOM_PICTURE_VARIABLE}, none) center / cover no-repeat`,
  ];
  return `:root[data-theme="glass-${tone}"][${WALLPAPER_ATTRIBUTE}="${CUSTOM_WALLPAPER}"] {\n  --glass-scene:${layers.length > 1 ? "\n    " : " "}${layers.join(",\n    ")};\n  --glass-scene-solid: ${sceneSolid(soft.scene, soft.dusk)};\n  --glass-clearest: ${String(CUSTOM_CLEAREST[tone])};\n}\n`;
}

/** The whole of src/tokens/wallpapers.css. */
export function wallpaperStylesheet(): string {
  const blocks = WALLPAPERS.flatMap((wallpaper) =>
    (["light", "dark"] as const).map((tone) => {
      const { scene, dusk } = sceneFor(wallpaper, tone);
      const selector = `:root[data-theme="glass-${tone}"][${WALLPAPER_ATTRIBUTE}="${wallpaper.id}"]`;
      // The default wallpaper also covers a page that has not chosen one yet.
      const selectors =
        wallpaper.id === DEFAULT_WALLPAPER
          ? `${selector},\n:root[data-theme="glass-${tone}"]:not([${WALLPAPER_ATTRIBUTE}])`
          : selector;
      // The picker's preview of it, in the tone the page is in.
      const root =
        tone === "dark" ? ':root[data-theme="glass-dark"]' : ':root:not([data-theme="glass-dark"])';
      return [
        `${selectors} {\n  --glass-scene:\n    ${sceneCss(scene, dusk)};\n  --glass-scene-solid: ${sceneSolid(scene, dusk)};\n}\n`,
        `${root} .wallpaper-swatch[data-swatch="${wallpaper.id}"] {\n  background:\n    ${sceneCss(scene, dusk, true)};\n}\n`,
      ].join("\n");
    }),
  );
  return [
    "/* Generated from src/tokens/wallpapers.ts by `pnpm wallpapers:css`. Do not edit by hand. */",
    "",
    ...blocks,
    "/* The person's own picture, kept in this browser (src/state/customWallpaper.ts). */",
    "",
    customBlock("light"),
    customBlock("dark"),
  ].join("\n");
}
