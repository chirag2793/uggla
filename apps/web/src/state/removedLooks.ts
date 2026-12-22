/**
 * Earlier versions let a person pick a look, a wallpaper (their own picture included) and how the
 * glass behaved. Those choices are gone; this deletes what they left in the browser, so a picture
 * nobody can see any more is not kept.
 */
const KEYS = [
  "uggla.look",
  "uggla.wallpaper",
  "uggla.glass-strength",
  "uggla.glass-menus",
  "uggla.glass-lens",
  "uggla.wallpaper-drift",
] as const;

/** The IndexedDB database that held the person's own picture. */
const PICTURE_DATABASE = "uggla-wallpaper";

export function forgetRemovedLooks(): void {
  try {
    for (const key of KEYS) {
      globalThis.localStorage.removeItem(key);
    }
    // Some environments (tests, hardened browsers) have no IndexedDB at all.
    if (typeof indexedDB !== "undefined") {
      indexedDB.deleteDatabase(PICTURE_DATABASE);
    }
  } catch {
    // Storage can be unavailable (private windows): then there is nothing kept either.
  }
}
