export type ThemeName = "light" | "dark" | "high-contrast" | "glass-light" | "glass-dark";

/**
 * Glass is the default look (see DEFAULT_THEME_CHOICE). The classic themes stay, and Settings
 * offers all five. In the classic themes Glassy UI's components render as solid surfaces.
 */
export const THEMES: readonly ThemeName[] = [
  "light",
  "dark",
  "high-contrast",
  "glass-light",
  "glass-dark",
];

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

/**
 * Stored when someone picked the classic themes that follow the operating system: light or dark,
 * or high contrast. Kept as it was, so a choice made before glass became the default stays.
 */
export const SYSTEM_THEME = "system";

/**
 * Glass that follows the operating system: glass dark when it prefers dark, otherwise glass
 * light, and high contrast when it asks for more contrast. This is what someone gets until they
 * pick a theme. public/theme-boot.js mirrors it so the first paint already has the right theme.
 */
export const GLASS_SYSTEM_THEME = "auto";

export type ThemeChoice = ThemeName | typeof SYSTEM_THEME | typeof GLASS_SYSTEM_THEME;

/** The choice when none is stored. */
export const DEFAULT_THEME_CHOICE: ThemeChoice = GLASS_SYSTEM_THEME;

export function isThemeChoice(value: unknown): value is ThemeChoice {
  return value === SYSTEM_THEME || value === GLASS_SYSTEM_THEME || isThemeName(value);
}

/** True for the two choices that follow the operating system. */
export function followsSystem(
  choice: ThemeChoice,
): choice is typeof SYSTEM_THEME | typeof GLASS_SYSTEM_THEME {
  return choice === SYSTEM_THEME || choice === GLASS_SYSTEM_THEME;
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

const fadeTimers = new WeakMap<HTMLElement, number>();

/**
 * Lets colours ease across for a moment instead of flipping, by putting `theme-fading` on the
 * root for 350 ms. A change of theme does this, and so does a change of look.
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

/** The classic theme the operating system asks for: high contrast, dark or light. */
export function getSystemPreferredTheme(): ThemeName {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
    return "light";
  }
  if (window.matchMedia("(prefers-contrast: more)").matches) {
    return "high-contrast";
  }
  if (window.matchMedia("(prefers-color-scheme: dark)").matches) {
    return "dark";
  }
  return "light";
}

/**
 * The glass theme the operating system asks for. High contrast still wins: someone who asked
 * their system for more contrast gets the solid high-contrast theme, not glass.
 */
export function getSystemGlassTheme(): ThemeName {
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
  if (choice === GLASS_SYSTEM_THEME) {
    return getSystemGlassTheme();
  }
  if (choice === SYSTEM_THEME) {
    return getSystemPreferredTheme();
  }
  return choice;
}

export function prefersReducedMotion(): boolean {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
    return false;
  }
  return window.matchMedia("(prefers-reduced-motion: reduce)").matches;
}
