import * as React from "react";
import {
  DEFAULT_WALLPAPER,
  isWallpaperChoice,
  WALLPAPER_ATTRIBUTE,
  type WallpaperChoice,
} from "../tokens/wallpapers";

/**
 * How the glass themes look: which wallpaper sits behind the glass. Kept in this browser's
 * storage, like the theme, and mirrored onto the root element so the stylesheet can draw it.
 */

export const WALLPAPER_KEY = "uggla.wallpaper";

const listeners = new Set<() => void>();
let memoryWallpaper: WallpaperChoice | null = null;

function readStored(key: string): string | null {
  try {
    return globalThis.localStorage.getItem(key);
  } catch {
    // Storage can be unavailable (private windows, tests); choices then last for the page.
    return null;
  }
}

function writeStored(key: string, value: string): void {
  try {
    globalThis.localStorage.setItem(key, value);
  } catch {
    // Kept in memory only.
  }
}

function notify(): void {
  listeners.forEach((listener) => {
    listener();
  });
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function readWallpaper(): WallpaperChoice {
  const stored = readStored(WALLPAPER_KEY);
  if (isWallpaperChoice(stored)) {
    return stored;
  }
  return memoryWallpaper ?? DEFAULT_WALLPAPER;
}

/** Puts the stored glass look on the root element. Safe to call more than once. */
export function applyGlassLook(root: HTMLElement = document.documentElement): void {
  root.setAttribute(WALLPAPER_ATTRIBUTE, readWallpaper());
}

export function setWallpaper(choice: WallpaperChoice): void {
  memoryWallpaper = choice;
  writeStored(WALLPAPER_KEY, choice);
  if (typeof document !== "undefined") {
    applyGlassLook();
  }
  notify();
}

export function useWallpaper(): WallpaperChoice {
  return React.useSyncExternalStore(subscribe, readWallpaper, () => DEFAULT_WALLPAPER);
}
