export type ThemeName = "glass-light" | "glass-dark" | "high-contrast";

/** Light and dark are both drawn in glass; high contrast is solid, for those who need it. */
export const THEMES: readonly ThemeName[] = ["glass-light", "glass-dark", "high-contrast"];

/** The theme to fall back on when nothing else says which theme is showing. */
export const DEFAULT_THEME: ThemeName = "glass-light";

export const THEME_ATTRIBUTE = "data-theme";

/** Glassy UI reads its light or dark tokens from this attribute on the root element. */
export const GLASS_THEME_ATTRIBUTE = "data-lg-theme";

export type GlassTone = "light" | "dark";

/** True for the themes drawn with translucent glass. */
export function isGlassTheme(theme: ThemeName): boolean {
  return theme === "glass-light" || theme === "glass-dark";
}

/** The Glassy UI tone that matches an Uggla theme. */
export function glassToneOf(theme: ThemeName): GlassTone {
  return theme === "glass-dark" ? "dark" : "light";
}

export interface ThemeDescriptor {
  readonly id: ThemeName;
  readonly messageId: string;
  readonly defaultLabel: string;
}

export const THEME_DESCRIPTORS: Readonly<Record<ThemeName, ThemeDescriptor>> = {
  "glass-light": { id: "glass-light", messageId: "theme.light", defaultLabel: "Light" },
  "glass-dark": { id: "glass-dark", messageId: "theme.dark", defaultLabel: "Dark" },
  "high-contrast": {
    id: "high-contrast",
    messageId: "theme.highContrast",
    defaultLabel: "High contrast",
  },
};

export function isThemeName(value: unknown): value is ThemeName {
  return value === "glass-light" || value === "glass-dark" || value === "high-contrast";
}

/**
 * Follows the operating system: dark when it prefers dark, otherwise light, and high contrast
 * when it asks for more contrast. This is what someone gets until they pick a theme.
 * public/theme-boot.js mirrors it so the first paint already has the right theme.
 */
export const SYSTEM_THEME = "auto";

export type ThemeChoice = ThemeName | typeof SYSTEM_THEME;

/** The choice when none is stored. */
export const DEFAULT_THEME_CHOICE: ThemeChoice = SYSTEM_THEME;

/** Choices stored by earlier versions, and what each one is now. */
const EARLIER_CHOICES: Readonly<Record<string, ThemeChoice>> = {
  light: "glass-light",
  dark: "glass-dark",
  system: SYSTEM_THEME,
};

export function isThemeChoice(value: unknown): value is ThemeChoice {
  return value === SYSTEM_THEME || isThemeName(value);
}

/** The choice a stored value stands for, or the default when it stands for none. */
export function storedThemeChoice(value: string | null): ThemeChoice {
  if (isThemeChoice(value)) {
    return value;
  }
  return (value === null ? undefined : EARLIER_CHOICES[value]) ?? DEFAULT_THEME_CHOICE;
}

/** True for the choice that follows the operating system. */
export function followsSystem(choice: ThemeChoice): choice is typeof SYSTEM_THEME {
  return choice === SYSTEM_THEME;
}

/**
 * Light and dark swap. High contrast has no pair, so a click must not leave it; Settings is how
 * you turn it off.
 */
export function flippedTheme(theme: ThemeName): ThemeName | null {
  switch (theme) {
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

const fadeTimers = new WeakMap<HTMLElement, number>();

/**
 * Lets colours ease across for a moment instead of flipping, by putting `theme-fading` on the
 * root for 350 ms when the theme changes.
 */
export function startThemeFade(root: HTMLElement): void {
  const prev = fadeTimers.get(root);
  if (prev !== undefined) {
    window.clearTimeout(prev);
  }
  root.classList.add("theme-fading");
  const timer = window.setTimeout(() => {
    fadeTimers.delete(root);
    root.classList.remove("theme-fading");
  }, 350);
  fadeTimers.set(root, timer);
}

/**
 * Applies the selected theme via `[data-theme="..."]` on the root element (`<html>` by default),
 * and keeps Glassy UI's `[data-lg-theme]` on the same element in step with it.
 * This only sets the attributes; the choice itself is kept in this browser's localStorage
 
 */
export function applyTheme(theme: ThemeName, target?: HTMLElement): void {
  const root = target ?? (typeof document !== "undefined" ? document.documentElement : undefined);
  if (!root) {
    return;
  }
  const changing =
    root.getAttribute(THEME_ATTRIBUTE) !== null && root.getAttribute(THEME_ATTRIBUTE) !== theme;
  if (changing) {
    startThemeFade(root);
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

/**
 * The theme the operating system asks for. High contrast wins: someone who asked their system
 * for more contrast gets the solid high-contrast theme, not glass.
 */
export function getSystemTheme(): ThemeName {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
    return DEFAULT_THEME;
  }
  if (window.matchMedia("(prefers-contrast: more)").matches) {
    return "high-contrast";
  }
  if (window.matchMedia("(prefers-color-scheme: dark)").matches) {
    return "glass-dark";
  }
  return "glass-light";
}

/** The theme a choice shows right now. */
export function resolveThemeChoice(choice: ThemeChoice): ThemeName {
  return choice === SYSTEM_THEME ? getSystemTheme() : choice;
}

export function prefersReducedMotion(): boolean {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
    return false;
  }
  return window.matchMedia("(prefers-reduced-motion: reduce)").matches;
}
