import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  checkPicture,
  MAX_WALLPAPER_BYTES,
  pictureFromRecord,
  pictureRecord,
  type PictureStore,
} from "./customWallpaper";
import {
  loadCustomWallpaper,
  readWallpaper,
  removeCustomWallpaper,
  setWallpaper,
  uploadCustomWallpaper,
  WALLPAPER_KEY,
} from "./glassLook";
import { DEFAULT_WALLPAPER } from "../tokens/wallpapers";

const PNG = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13];
const JPEG = [0xff, 0xd8, 0xff, 0xe0, 0, 16];
const WEBP = [0x52, 0x49, 0x46, 0x46, 0, 0, 0, 0, 0x57, 0x45, 0x42, 0x50];
// The picture's content is what gives it away, so this is plain SVG with no script in it.
const SVG = '<svg xmlns="http://www.w3.org/2000/svg"><circle cx="4" cy="4" r="4" /></svg>';

function file(bytes: number[] | string, name: string, type: string): File {
  const body = typeof bytes === "string" ? bytes : new Uint8Array(bytes);
  return new File([body], name, { type });
}

/** A picture store that keeps the picture in memory, standing in for IndexedDB. */
function memoryStore(): PictureStore & { picture: Blob | null } {
  return {
    picture: null,
    get() {
      return Promise.resolve(this.picture);
    },
    put(picture) {
      this.picture = picture;
      return Promise.resolve();
    },
    remove() {
      this.picture = null;
      return Promise.resolve();
    },
  };
}

describe("what is kept in IndexedDB", () => {
  it("keeps the bytes and the type, not the Blob, and gives the same picture back", async () => {
    const record = await pictureRecord(new Blob([new Uint8Array(PNG)], { type: "image/png" }));
    expect(record.bytes).toBeInstanceOf(ArrayBuffer);
    expect(record).not.toBeInstanceOf(Blob);
    expect(record.type).toBe("image/png");

    const back = pictureFromRecord(record);
    expect(back).toBeInstanceOf(Blob);
    expect(back?.type).toBe("image/png");
    // jsdom's Blob has no arrayBuffer(), so the bytes are read the way the store reads them.
    const again = await pictureRecord(back as Blob);
    expect(Array.from(new Uint8Array(again.bytes))).toEqual(PNG);
  });

  it("still reads a picture kept as a Blob", () => {
    const blob = new Blob([new Uint8Array(PNG)], { type: "image/png" });
    expect(pictureFromRecord(blob)).toBe(blob);
  });

  it.each([
    ["nothing", undefined],
    ["null", null],
    ["a string", "image/png"],
    ["a record with no bytes", { type: "image/png" }],
    ["a record with empty bytes", { type: "image/png", bytes: new ArrayBuffer(0) }],
    ["a record with no type", { bytes: new Uint8Array(PNG).buffer }],
  ])("finds no picture in %s", (_name, value) => {
    expect(pictureFromRecord(value)).toBeNull();
  });
});

describe("checkPicture", () => {
  it.each([
    ["PNG", PNG, "a.png", "image/png"],
    ["JPEG", JPEG, "a.jpg", "image/jpeg"],
    ["WebP", WEBP, "a.webp", "image/webp"],
  ])("takes a %s picture", async (_name, bytes, name, type) => {
    expect(await checkPicture(file(bytes, name, type), name)).toBeNull();
  });

  it("goes by the bytes, not the name or the label", async () => {
    expect(await checkPicture(file(PNG, "holiday", ""), "holiday")).toBeNull();
    expect(await checkPicture(file(SVG, "a.png", "image/png"), "a.png")).toBe("svg");
    expect(await checkPicture(file("GIF89a....", "a.png", "image/png"), "a.png")).toBe("type");
  });

  it("refuses SVG however it is named", async () => {
    expect(await checkPicture(file(SVG, "a.svg", "image/svg+xml"), "a.svg")).toBe("svg");
    expect(await checkPicture(file(`<?xml version="1.0"?>${SVG}`, "a", ""), "a")).toBe("svg");
    expect(await checkPicture(file(PNG, "a.svg", ""), "a.svg")).toBe("svg");
  });

  it("refuses other files, empty files and pictures over 8 MB", async () => {
    expect(await checkPicture(file("%PDF-1.7", "a.pdf", "application/pdf"), "a.pdf")).toBe("type");
    expect(await checkPicture(file([], "a.png", "image/png"), "a.png")).toBe("empty");
    const big = new File([new Uint8Array(PNG), new Uint8Array(MAX_WALLPAPER_BYTES)], "big.png", {
      type: "image/png",
    });
    expect(await checkPicture(big, "big.png")).toBe("size");
    const justFits = new File(
      [new Uint8Array(PNG), new Uint8Array(MAX_WALLPAPER_BYTES - PNG.length)],
      "fits.png",
      { type: "image/png" },
    );
    expect(await checkPicture(justFits, "fits.png")).toBeNull();
  });
});

describe("the person's own wallpaper", () => {
  const root = document.documentElement;
  let urls = 0;
  const revoke = vi.fn();

  beforeEach(async () => {
    vi.stubGlobal("fetch", vi.fn());
    URL.createObjectURL = vi.fn(() => {
      urls += 1;
      return `blob:http://localhost/${String(urls)}`;
    });
    URL.revokeObjectURL = revoke;
    localStorage.clear();
    await removeCustomWallpaper(memoryStore());
    setWallpaper("soft");
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    root.removeAttribute("data-wallpaper");
    root.style.removeProperty("--glass-custom-picture");
  });

  it("keeps the picture in this browser and shows it, without sending it anywhere", async () => {
    const store = memoryStore();
    expect(await uploadCustomWallpaper(file(PNG, "me.png", "image/png"), store)).toBeNull();
    expect(store.picture).not.toBeNull();
    expect(readWallpaper()).toBe("custom");
    expect(localStorage.getItem(WALLPAPER_KEY)).toBe("custom");
    expect(root).toHaveAttribute("data-wallpaper", "custom");
    expect(root.style.getPropertyValue("--glass-custom-picture")).toMatch(/^url\("blob:/);
    expect(fetch).not.toHaveBeenCalled();
  });

  it("keeps nothing when the file is refused", async () => {
    const store = memoryStore();
    expect(await uploadCustomWallpaper(file(SVG, "x.svg", "image/svg+xml"), store)).toBe("svg");
    expect(store.picture).toBeNull();
    expect(readWallpaper()).toBe("soft");
  });

  it("says so when the browser can't keep it", async () => {
    const store: PictureStore = {
      get: () => Promise.resolve(null),
      put: () => Promise.reject(new Error("QuotaExceededError")),
      remove: () => Promise.resolve(),
    };
    expect(await uploadCustomWallpaper(file(PNG, "me.png", "image/png"), store)).toBe("storage");
    expect(readWallpaper()).toBe("soft");
  });

  it("goes back to a built-in wallpaper on Remove", async () => {
    const store = memoryStore();
    await uploadCustomWallpaper(file(JPEG, "me.jpg", "image/jpeg"), store);
    await removeCustomWallpaper(store);
    expect(store.picture).toBeNull();
    expect(readWallpaper()).toBe(DEFAULT_WALLPAPER);
    expect(root).toHaveAttribute("data-wallpaper", DEFAULT_WALLPAPER);
    expect(root.style.getPropertyValue("--glass-custom-picture")).toBe("");
    expect(revoke).toHaveBeenCalled();
  });

  it("shows the kept picture on the next visit, and the default when it is gone", async () => {
    const store = memoryStore();
    store.picture = new Blob([new Uint8Array(WEBP)], { type: "image/webp" });
    setWallpaper("custom");
    await loadCustomWallpaper(store);
    expect(root.style.getPropertyValue("--glass-custom-picture")).toMatch(/^url\("blob:/);
    expect(readWallpaper()).toBe("custom");

    store.picture = null;
    await loadCustomWallpaper(store);
    expect(readWallpaper()).toBe(DEFAULT_WALLPAPER);
    expect(root.style.getPropertyValue("--glass-custom-picture")).toBe("");
  });
});
