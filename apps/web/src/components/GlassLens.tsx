import type * as React from "react";
import { useOptionalPreferences } from "@/components/glassyui/glass-provider";
import { useLensFilter } from "@/components/glassyui/lib/use-refraction-filter";
import { lensSupported, useGlassLens, useGlassStrength } from "../state/glassLook";

/**
 * Whether the glass lens is drawn now: the person turned it on, this browser can draw it, and the
 * system asks for neither less motion nor less transparency. The classic themes draw solid
 * surfaces (Glassy UI's reduce-transparency, see GlassThemeProvider), so it is off there too.
 */
export function useGlassLensActive(): boolean {
  const on = useGlassLens();
  const { preferences } = useOptionalPreferences();
  return on && lensSupported() && !preferences.reduceMotion && !preferences.reduceTransparency;
}

/** The frost of a pane at this Glass strength, in px: --glass-blur in tokens.css. */
export function glassBlurAt(strength: number): number {
  return 8 + 16 * strength;
}

export interface SurfaceLens {
  /** The SVG filter, to render inside the surface. */
  readonly filterElement: React.ReactNode;
  /** Spread onto the surface: marks it while the lens is drawn and hands the lens its frost. */
  readonly surfaceProps: {
    readonly "data-glass-lens"?: "active";
    readonly style?: React.CSSProperties;
  };
}

/**
 * Glassy UI's lens (useLensFilter) on one of the app's own glass panes. The lens replaces the
 * pane's backdrop-filter with one SVG filter that frosts the wallpaper as much as the pane's CSS
 * does (--lg-lens-blur, kept equal to --glass-blur) and bends it along the rounded edge. The pane's
 * tint stays, so its text keeps the contrast src/tokens/glassContrast.ts checks. glass.css turns
 * off the colour split, which could mix colours the wallpaper does not have.
 */
export function useSurfaceLens(surfaceRef: React.RefObject<HTMLElement | null>): SurfaceLens {
  const active = useGlassLensActive();
  const blur = glassBlurAt(useGlassStrength());
  const { preferences } = useOptionalPreferences();
  const lens = useLensFilter(surfaceRef, {
    enabled: active,
    signature: `${preferences.theme}:${String(blur)}`,
  });
  if (!active) {
    return { filterElement: null, surfaceProps: {} };
  }
  // SAFETY: CSSProperties has no custom-property index; these are string-valued properties.
  const style = {
    "--lg-lens-blur": String(blur),
    ...(lens.filterStyle === undefined ? null : { "--lg-lens-filter": lens.filterStyle }),
  } as React.CSSProperties;
  return {
    filterElement: lens.filterElement,
    surfaceProps: lens.active ? { "data-glass-lens": "active", style } : { style },
  };
}
