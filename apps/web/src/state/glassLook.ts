import * as React from "react";
import {
  CUSTOM_PICTURE_VARIABLE,
  CUSTOM_WALLPAPER,
  DEFAULT_WALLPAPER,
  isWallpaperChoice,
  WALLPAPER_ATTRIBUTE,
  type WallpaperChoice,
} from "../tokens/wallpapers";
import { startThemeFade } from "../tokens/themes";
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
export const LOOK_KEY = "uggla.look";
export const GLASS_STRENGTH_KEY = "uggla.glass-strength";
export const GLASS_MENUS_KEY = "uggla.glass-menus";
export const GLASS_LENS_KEY = "uggla.glass-lens";
export const WALLPAPER_DRIFT_KEY = "uggla.wallpaper-drift";

export const LOOK_IDS = ["arctic", "obsidian", "fjord", "iris"] as const;
export type LookId = (typeof LOOK_IDS)[number];
export const DEFAULT_LOOK: LookId = "arctic";
export const LOOK_ATTRIBUTE = "data-look";

export function isLookId(value: unknown): value is LookId {
  return LOOK_IDS.some((id) => id === value);
}

/**
 * Glass strength, 0 to 1: how see-through and how blurred the panes are. 0 is frosted, 1 the
 * clearest glass that still keeps text at 4.5:1 (the floor is --glass-clearest in tokens.css).
 */
export const DEFAULT_GLASS_STRENGTH = 0.75;
export const GLASS_STRENGTH_VARIABLE = "--glass-strength";
export const GLASS_MENUS_ATTRIBUTE = "data-glass-menus";
export const WALLPAPER_DRIFT_ATTRIBUTE = "data-wallpaper-drift";
/** "ready" on the root once the person's own picture is decoded; absent until then. */
export const PICTURE_READY_ATTRIBUTE = "data-wallpaper-picture";

const listeners = new Set<() => void>();
let memoryWallpaper: WallpaperChoice | null = null;
let memoryLook: LookId | null = null;
let memoryStrength: number | null = null;
let memoryMenus: boolean | null = null;
let memoryLens: boolean | null = null;
let memoryDrift: boolean | null = null;
/** A blob: URL for the person's own picture, once it has been read from this browser. */
let pictureUrl: string | null = null;
/** True once the browser has decoded that picture, so it can be shown without a pop. */
let pictureReady = false;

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

export function readLook(): LookId {
  const stored = readStored(LOOK_KEY);
  if (isLookId(stored)) {
    return stored;
  }
  return memoryLook ?? DEFAULT_LOOK;
}

export function readGlassStrength(): number {
  const stored = readStored(GLASS_STRENGTH_KEY);
  const value = stored === null ? Number.NaN : Number(stored);
  if (Number.isFinite(value)) {
    return Math.min(Math.max(value, 0), 1);
  }
  return memoryStrength ?? DEFAULT_GLASS_STRENGTH;
}

/** Whether menus, dropdowns and pickers are glass too. On unless the person turns it off. */
export function readGlassMenus(): boolean {
  const stored = readStored(GLASS_MENUS_KEY);
  if (stored === "on" || stored === "off") {
    return stored === "on";
  }
  return memoryMenus ?? true;
}

/** Whether the person turned the glass lens on. Off unless they do. */
export function readGlassLens(): boolean {
  const stored = readStored(GLASS_LENS_KEY);
  if (stored === "on" || stored === "off") {
    return stored === "on";
  }
  return memoryLens ?? false;
}

/**
 * Whether the wallpaper drifts slowly. Off unless the person turns it on: the drift is a
 * transform that never ends, so the browser re-blurs every frosted pane behind it on every frame,
 * even while nobody touches the page.
 */
export function readWallpaperDrift(): boolean {
  const stored = readStored(WALLPAPER_DRIFT_KEY);
  if (stored === "on" || stored === "off") {
    return stored === "on";
  }
  return memoryDrift ?? false;
}

/**
 * Whether this browser can draw the glass lens. The lens is an SVG filter inside backdrop-filter,
 * which only Chromium draws: WebKit and Gecko drop the whole declaration, and CSS.supports() says
 * yes in all three, so the engine is told apart by userAgentData, which only Chromium has (the
 * same test as Glassy UI's lens, src/components/glassyui/lib/use-refraction-filter.tsx).
 */
export function lensSupported(
  nav: object | null = typeof navigator === "undefined" ? null : navigator,
): boolean {
  return nav !== null && "userAgentData" in nav && typeof ResizeObserver !== "undefined";
}

function root(): HTMLElement | null {
  return typeof document === "undefined" ? null : document.documentElement;
}

/** Puts the stored glass look on the root element. Safe to call more than once. */
export function applyGlassLook(element: HTMLElement | null = root()): void {
  if (element === null) {
    return;
  }
  element.setAttribute(LOOK_ATTRIBUTE, readLook());
  element.setAttribute(WALLPAPER_ATTRIBUTE, readWallpaper());
  element.setAttribute(GLASS_MENUS_ATTRIBUTE, readGlassMenus() ? "on" : "off");
  element.setAttribute(WALLPAPER_DRIFT_ATTRIBUTE, readWallpaperDrift() ? "on" : "off");
  element.style.setProperty(GLASS_STRENGTH_VARIABLE, String(readGlassStrength()));
  if (pictureUrl !== null && pictureReady) {
    element.setAttribute(PICTURE_READY_ATTRIBUTE, "ready");
  } else {
    element.removeAttribute(PICTURE_READY_ATTRIBUTE);
  }
  if (pictureUrl === null) {
    element.style.removeProperty(CUSTOM_PICTURE_VARIABLE);
  } else {
    element.style.setProperty(CUSTOM_PICTURE_VARIABLE, `url("${pictureUrl}")`);
  }
}

export function setLook(choice: LookId, { syncWallpaper = true } = {}): void {
  const element = root();
  if (element !== null && readLook() !== choice) {
    // The accent, the panes and the sidebar colours all change with the look: ease across.
    startThemeFade(element);
  }
  memoryLook = choice;
  writeStored(LOOK_KEY, choice);
  if (syncWallpaper && readWallpaper() !== CUSTOM_WALLPAPER) {
    memoryWallpaper = choice;
    writeStored(WALLPAPER_KEY, choice);
  }
  applyGlassLook();
  notify();
}

export function setWallpaper(choice: WallpaperChoice): void {
  memoryWallpaper = choice;
  writeStored(WALLPAPER_KEY, choice);
  applyGlassLook();
  notify();
}

export function setGlassStrength(strength: number): void {
  const value = Math.min(Math.max(strength, 0), 1);
  memoryStrength = value;
  writeStored(GLASS_STRENGTH_KEY, String(value));
  applyGlassLook();
  notify();
}

export function setGlassMenus(on: boolean): void {
  memoryMenus = on;
  writeStored(GLASS_MENUS_KEY, on ? "on" : "off");
  applyGlassLook();
  notify();
}

export function setGlassLens(on: boolean): void {
  memoryLens = on;
  writeStored(GLASS_LENS_KEY, on ? "on" : "off");
  notify();
}

export function setWallpaperDrift(on: boolean): void {
  memoryDrift = on;
  writeStored(WALLPAPER_DRIFT_KEY, on ? "on" : "off");
  applyGlassLook();
  notify();
}

/**
 * Resolves once the browser has decoded the picture at `url`. Where it cannot be asked (no
 * HTMLImageElement.decode), or the picture cannot be decoded, it resolves at once: the picture
 * is then drawn as soon as it is ready, which is no worse than before.
 */
async function decoded(url: string): Promise<void> {
  if (typeof Image === "undefined") {
    return;
  }
  const image = new Image();
  image.src = url;
  if (typeof image.decode !== "function") {
    return;
  }
  try {
    await image.decode();
  } catch {
    // Shown as it is.
  }
}

function showPicture(picture: Blob | null): void {
  if (pictureUrl !== null) {
    URL.revokeObjectURL(pictureUrl);
  }
  pictureUrl = picture === null ? null : URL.createObjectURL(picture);
  pictureReady = false;
  applyGlassLook();
  notify();
  // The picture fades in once it is decoded, instead of the plain scene showing first and then
  // snapping to the picture (src/styles/glass.css, [data-wallpaper-picture]).
  const url = pictureUrl;
  if (url !== null) {
    void decoded(url).then(() => {
      if (pictureUrl === url) {
        pictureReady = true;
        applyGlassLook();
      }
    });
  }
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

export function useLook(): LookId {
  return React.useSyncExternalStore(subscribe, readLook, () => DEFAULT_LOOK);
}

/** The blob: URL of the person's own picture, or null when there is none. */
export function useCustomPicture(): string | null {
  return React.useSyncExternalStore(
    subscribe,
    () => pictureUrl,
    () => null,
  );
}

export function useGlassStrength(): number {
  return React.useSyncExternalStore(subscribe, readGlassStrength, () => DEFAULT_GLASS_STRENGTH);
}

export function useGlassMenus(): boolean {
  return React.useSyncExternalStore(subscribe, readGlassMenus, () => true);
}

export function useGlassLens(): boolean {
  return React.useSyncExternalStore(subscribe, readGlassLens, () => false);
}

export function useWallpaperDrift(): boolean {
  return React.useSyncExternalStore(subscribe, readWallpaperDrift, () => false);
}
