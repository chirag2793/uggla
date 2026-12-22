import type * as React from "react";
import { GlassPreferencesProvider } from "@/components/glass/preferences";
import { glassToneOf, isGlassTheme, type ThemeName } from "../tokens/themes";

export interface GlassThemeProviderProps {
  readonly theme: ThemeName;
  readonly children: React.ReactNode;
}

/**
 * Provides Uggla's glass preferences derived from the active theme:
 * light/dark tone follows the theme, and classic opaque themes opt into reduced transparency.
 */
export function GlassThemeProvider({
  theme,
  children,
}: GlassThemeProviderProps): React.ReactElement {
  const tone = glassToneOf(theme);
  return (
    <GlassPreferencesProvider
      theme={tone}
      {...(isGlassTheme(theme) ? {} : { reduceTransparency: true })}
    >
      {children}
    </GlassPreferencesProvider>
  );
}
