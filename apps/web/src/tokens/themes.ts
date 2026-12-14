export type ThemeName = "light" | "dark" | "high-contrast" | "glass-light" | "glass-dark";

/**
 * The legacy themes stay until the glass themes reach parity; the switch in Settings offers all
 * five. In the legacy themes Glassy UI's components render as solid surfaces.
 */
export const THEMES: readonly ThemeName[] = [
  "light",
  "dark",
  "high-contrast",
  "glass-light",
  "glass-dark",
];

export const DEFAULT_THEME: ThemeName = "light";

export const THEME_ATTRIBUTE = "data-theme";

/** Glassy UI reads its light or dark tokens from this attribute on the root element. */
export const GLASS_THEME_ATTRIBUTE = "data-lg-theme";

export type GlassTone = "light" | "dark";

/** True for the themes drawn with translucent glass. */
export function isGlassTheme(theme: ThemeName): boolean {
  return theme === "glass-light" || theme === "glass-dark";
}

/** The Glassy UI tone that matches an Uggla theme: dark for the two dark themes, else light. */
export function glassToneOf(theme: ThemeName): GlassTone {
  return theme === "dark" || theme === "glass-dark" ? "dark" : "light";
}

export interface ThemeDescriptor {
  readonly id: ThemeName;
  readonly messageId: string;
  readonly defaultLabel: string;
}

export const THEME_DESCRIPTORS: Readonly<Record<ThemeName, ThemeDescriptor>> = {
  light: {
    id: "light",
    messageId: "theme.light",
    defaultLabel: "Light",
  },
  dark: {
    id: "dark",
    messageId: "theme.dark",
    defaultLabel: "Dark",
  },
  "high-contrast": {
    id: "high-contrast",
    messageId: "theme.highContrast",
    defaultLabel: "High contrast",
  },
  "glass-light": {
    id: "glass-light",
    messageId: "theme.glassLight",
    defaultLabel: "Glass light",
  },
  "glass-dark": {
    id: "glass-dark",
    messageId: "theme.glassDark",
    defaultLabel: "Glass dark",
  },
};

export function isThemeName(value: unknown): value is ThemeName {
  return (
    value === "light" ||
    value === "dark" ||
    value === "high-contrast" ||
    value === "glass-light" ||
    value === "glass-dark"
  );
}

/** Stored when the app should follow the operating system instead of a fixed theme. */
export const SYSTEM_THEME = "system";

export type ThemeChoice = ThemeName | typeof SYSTEM_THEME;

export function isThemeChoice(value: unknown): value is ThemeChoice {
  return value === SYSTEM_THEME || isThemeName(value);
}

/**
 * The other theme in the same family. Light and dark swap, and so do the two glass themes.
 * High contrast has no pair, so a click must not leave it; the menu is how you pick another theme.
 */
export function flippedTheme(theme: ThemeName): ThemeName | null {
  switch (theme) {
    case "light":
      return "dark";
    case "dark":
      return "light";
    case "glass-light":
      return "glass-dark";
    case "glass-dark":
      return "glass-light";
    case "high-contrast":
      return null;
  }
}

/** Calls `onChange` when the system's colour scheme or contrast preference changes. */
export function watchSystemTheme(onChange: () => void): () => void {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
    return () => {};
  }
  const queries = ["(prefers-color-scheme: dark)", "(prefers-contrast: more)"];
  const lists = queries.map((query) => window.matchMedia(query));
  for (const list of lists) {
    list.addEventListener("change", onChange);
  }
  return () => {
    for (const list of lists) {
      list.removeEventListener("change", onChange);
    }
  };
}

/**
 * Applies the selected theme via `[data-theme="..."]` on the root element (`<html>` by default),
 * and keeps Glassy UI's `[data-lg-theme]` on the same element in step with it.
 * Theme preference is kept in memory / DOM attribute rather than browser storage.
 */
export function applyTheme(theme: ThemeName, target?: HTMLElement): void {
  const root = target ?? (typeof document !== "undefined" ? document.documentElement : undefined);
  if (!root) {
    return;
  }
  const changing =
    root.getAttribute(THEME_ATTRIBUTE) !== null && root.getAttribute(THEME_ATTRIBUTE) !== theme;
  if (changing) {
    // Colours ease across for a moment instead of flipping.
    root.classList.add("theme-fading");
    window.setTimeout(() => {
      root.classList.remove("theme-fading");
    }, 350);
  }
  root.setAttribute(THEME_ATTRIBUTE, theme);
  root.setAttribute(GLASS_THEME_ATTRIBUTE, glassToneOf(theme));
}

export function getAppliedTheme(target?: HTMLElement): ThemeName {
  const root = target ?? (typeof document !== "undefined" ? document.documentElement : undefined);
  if (!root) {
    return DEFAULT_THEME;
  }
  const attr = root.getAttribute(THEME_ATTRIBUTE);
  return isThemeName(attr) ? attr : DEFAULT_THEME;
}

export function getSystemPreferredTheme(): ThemeName {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
    return DEFAULT_THEME;
  }
  if (window.matchMedia("(prefers-contrast: more)").matches) {
    return "high-contrast";
  }
  if (window.matchMedia("(prefers-color-scheme: dark)").matches) {
    return "dark";
  }
  return "light";
}

export function prefersReducedMotion(): boolean {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
    return false;
  }
  return window.matchMedia("(prefers-reduced-motion: reduce)").matches;
}
