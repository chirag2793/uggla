import * as React from "react";
import {
  CUSTOM_PICTURE_VARIABLE,
  CUSTOM_WALLPAPER,
  DEFAULT_WALLPAPER,
  isWallpaperChoice,
  WALLPAPER_ATTRIBUTE,
  type WallpaperChoice,
} from "../tokens/wallpapers";
import {
  checkPicture,
  indexedDbPictureStore,
  type PictureProblem,
  type PictureStore,
} from "./customWallpaper";

/**
 * How the glass themes look: which wallpaper sits behind the glass. Kept in this browser's
 * storage, like the theme, and mirrored onto the root element so the stylesheet can draw it.
 * The person's own picture is kept in this browser too (src/state/customWallpaper.ts).
 */

export const WALLPAPER_KEY = "uggla.wallpaper";

const listeners = new Set<() => void>();
let memoryWallpaper: WallpaperChoice | null = null;
/** A blob: URL for the person's own picture, once it has been read from this browser. */
let pictureUrl: string | null = null;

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

function root(): HTMLElement | null {
  return typeof document === "undefined" ? null : document.documentElement;
}

/** Puts the stored glass look on the root element. Safe to call more than once. */
export function applyGlassLook(element: HTMLElement | null = root()): void {
  if (element === null) {
    return;
  }
  element.setAttribute(WALLPAPER_ATTRIBUTE, readWallpaper());
  if (pictureUrl === null) {
    element.style.removeProperty(CUSTOM_PICTURE_VARIABLE);
  } else {
    element.style.setProperty(CUSTOM_PICTURE_VARIABLE, `url("${pictureUrl}")`);
  }
}

export function setWallpaper(choice: WallpaperChoice): void {
  memoryWallpaper = choice;
  writeStored(WALLPAPER_KEY, choice);
  applyGlassLook();
  notify();
}

function showPicture(picture: Blob | null): void {
  if (pictureUrl !== null) {
    URL.revokeObjectURL(pictureUrl);
  }
  pictureUrl = picture === null ? null : URL.createObjectURL(picture);
  applyGlassLook();
  notify();
}

/**
 * Reads the person's own picture from this browser, if they kept one. When the chosen wallpaper
 * is their picture and it is gone (storage cleared), the default comes back.
 */
export async function loadCustomWallpaper(
  store: PictureStore = indexedDbPictureStore,
): Promise<void> {
  let picture: Blob | null = null;
  try {
    picture = await store.get();
  } catch {
    // No IndexedDB here (some private windows): there is no picture to show.
  }
  showPicture(picture);
  if (picture === null && readWallpaper() === CUSTOM_WALLPAPER) {
    setWallpaper(DEFAULT_WALLPAPER);
  }
}

export type UploadProblem = PictureProblem | "storage";

/** Keeps `file` in this browser and shows it behind the glass, or says why it can't. */
export async function uploadCustomWallpaper(
  file: File,
  store: PictureStore = indexedDbPictureStore,
): Promise<UploadProblem | null> {
  const problem = await checkPicture(file, file.name);
  if (problem !== null) {
    return problem;
  }
  // Keep the bytes only, under the format the check found, never the file's name.
  const picture = new Blob([file], { type: file.type });
  try {
    await store.put(picture);
  } catch {
    return "storage";
  }
  showPicture(picture);
  setWallpaper(CUSTOM_WALLPAPER);
  return null;
}

/** Deletes the person's picture from this browser and goes back to a built-in wallpaper. */
export async function removeCustomWallpaper(
  store: PictureStore = indexedDbPictureStore,
): Promise<void> {
  try {
    await store.remove();
  } finally {
    showPicture(null);
    if (readWallpaper() === CUSTOM_WALLPAPER) {
      setWallpaper(DEFAULT_WALLPAPER);
    }
  }
}

export function useWallpaper(): WallpaperChoice {
  return React.useSyncExternalStore(subscribe, readWallpaper, () => DEFAULT_WALLPAPER);
}

/** The blob: URL of the person's own picture, or null when there is none. */
export function useCustomPicture(): string | null {
  return React.useSyncExternalStore(
    subscribe,
    () => pictureUrl,
    () => null,
  );
}
