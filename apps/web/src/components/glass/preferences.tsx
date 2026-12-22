import * as React from "react";

export interface GlassPreferences {
  readonly theme: "light" | "dark";
  readonly reduceMotion: boolean;
  readonly reduceTransparency: boolean;
}

interface GlassPreferencesContextValue {
  readonly preferences: GlassPreferences;
}

const DEFAULT_PREFERENCES: GlassPreferences = {
  theme: "dark",
  reduceMotion: false,
  reduceTransparency: false,
};

const GlassPreferencesContext = React.createContext<GlassPreferencesContextValue>({
  preferences: DEFAULT_PREFERENCES,
});

function readMedia(query: string): boolean {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
    return false;
  }
  return window.matchMedia(query).matches;
}

export interface GlassPreferencesProviderProps {
  readonly theme: "light" | "dark";
  readonly reduceTransparency?: boolean;
  readonly reduceMotion?: boolean;
  readonly children: React.ReactNode;
}

/**
 * Provides reduced-motion and reduced-transparency state for Uggla's glass system
 * and mirrors those preferences onto the root element so CSS responds immediately.
 */
export function GlassPreferencesProvider({
  theme,
  reduceTransparency: reduceTransparencyOverride,
  reduceMotion: reduceMotionOverride,
  children,
}: GlassPreferencesProviderProps): React.ReactElement {
  const [systemReduceMotion, setSystemReduceMotion] = React.useState(() =>
    readMedia("(prefers-reduced-motion: reduce)"),
  );
  const [systemReduceTransparency, setSystemReduceTransparency] = React.useState(() =>
    readMedia("(prefers-reduced-transparency: reduce)"),
  );

  React.useEffect(() => {
    if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
      return;
    }
    const motionMq = window.matchMedia("(prefers-reduced-motion: reduce)");
    const transparencyMq = window.matchMedia("(prefers-reduced-transparency: reduce)");
    const onMotion = () => {
      setSystemReduceMotion(motionMq.matches);
    };
    const onTransparency = () => {
      setSystemReduceTransparency(transparencyMq.matches);
    };
    motionMq.addEventListener("change", onMotion);
    transparencyMq.addEventListener("change", onTransparency);
    return () => {
      motionMq.removeEventListener("change", onMotion);
      transparencyMq.removeEventListener("change", onTransparency);
    };
  }, []);

  const reduceMotion = reduceMotionOverride ?? systemReduceMotion;
  const reduceTransparency = reduceTransparencyOverride ?? systemReduceTransparency;

  React.useEffect(() => {
    if (typeof document === "undefined") {
      return;
    }
    const root = document.documentElement;
    if (reduceMotion) {
      root.setAttribute("data-ug-reduce-motion", "1");
    } else {
      root.removeAttribute("data-ug-reduce-motion");
    }
    if (reduceTransparency) {
      root.setAttribute("data-ug-reduce-transparency", "1");
    } else {
      root.removeAttribute("data-ug-reduce-transparency");
    }
  }, [reduceMotion, reduceTransparency]);

  const value = React.useMemo<GlassPreferencesContextValue>(
    () => ({
      preferences: {
        theme,
        reduceMotion,
        reduceTransparency,
      },
    }),
    [theme, reduceMotion, reduceTransparency],
  );

  return (
    <GlassPreferencesContext.Provider value={value}>{children}</GlassPreferencesContext.Provider>
  );
}

export function useGlassPreferences(): GlassPreferencesContextValue {
  return React.useContext(GlassPreferencesContext);
}
