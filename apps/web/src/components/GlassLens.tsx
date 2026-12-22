import type * as React from "react";
import { useGlassPreferences } from "@/components/glass/preferences";
import { lensSupported, useGlassLens, useGlassStrength } from "../state/glassLook";

/**
 * Whether the enhanced glass lens treatment is enabled: the user turned it on,
 * the browser supports it, and neither reduced motion nor reduced transparency is active.
 */
export function useGlassLensActive(): boolean {
  const on = useGlassLens();
  const { preferences } = useGlassPreferences();
  return on && lensSupported() && !preferences.reduceMotion && !preferences.reduceTransparency;
}

/** The frost of a pane at this Glass strength, in px: --glass-blur in tokens.css. */
export function glassBlurAt(strength: number): number {
  return 8 + 16 * strength;
}

export interface SurfaceLens {
  readonly filterElement: React.ReactNode;
  readonly surfaceProps: {
    readonly "data-glass-lens"?: "active";
    readonly style?: React.CSSProperties;
  };
}

/**
 * Returns optical edge/blur properties for a focal glass pane without relying
 * on third-party SVG displacement filters.
 */
export function useSurfaceLens(): SurfaceLens {
  const active = useGlassLensActive();
  const blur = glassBlurAt(useGlassStrength());
  if (!active) {
    return { filterElement: null, surfaceProps: {} };
  }
  const style = {
    "--ug-lens-blur": `${String(blur)}px`,
  } as React.CSSProperties;
  return {
    filterElement: null,
    surfaceProps: { "data-glass-lens": "active", style },
  };
}
