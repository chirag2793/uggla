import * as React from "react";
import { GlassProvider } from "@/components/glassyui/glass-provider";
import { glassToneOf, isGlassTheme, type ThemeName } from "../tokens/themes";

export interface GlassThemeProviderProps {
  readonly theme: ThemeName;
  readonly children: React.ReactNode;
}

/**
 * Glassy UI's preferences, decided by Uggla's theme switch rather than saved by Glassy UI:
 * its light or dark tone follows the theme, and in the legacy themes (light, dark, high
 * contrast) its components draw as solid surfaces. In the glass themes the system's own
 * reduce-transparency and reduce-motion settings still apply.
 */
export function GlassThemeProvider({
  theme,
  children,
}: GlassThemeProviderProps): React.ReactElement {
  const tone = glassToneOf(theme);
  const overrides = React.useMemo(
    () => (isGlassTheme(theme) ? { theme: tone } : { theme: tone, reduceTransparency: true }),
    [theme, tone],
  );
  return (
    <GlassProvider defaultTheme={tone} overrides={overrides}>
      {children}
    </GlassProvider>
  );
}
