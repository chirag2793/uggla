/**
 * The person's own wallpaper picture. It stays in this browser: it is kept in IndexedDB and
 * shown from a blob: URL, and no code here sends it anywhere.
 */

/** The largest picture accepted, in bytes. */
export const MAX_WALLPAPER_BYTES = 8 * 1024 * 1024;

/** What the file chooser offers. The bytes are checked again after a file is picked. */
export const WALLPAPER_ACCEPT = "image/png,image/jpeg,image/webp";

export type PictureProblem = "svg" | "type" | "size" | "empty";

/** The picture formats accepted, told apart by their first bytes, not by name or label. */
function pictureFormat(head: Uint8Array): "png" | "jpeg" | "webp" | null {
  const starts = (bytes: readonly number[], at = 0): boolean =>
    bytes.every((byte, i) => head[at + i] === byte);
  if (starts([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])) {
    return "png";
  }
  if (starts([0xff, 0xd8, 0xff])) {
    return "jpeg";
  }
  // "RIFF" .... "WEBP"
  if (starts([0x52, 0x49, 0x46, 0x46]) && starts([0x57, 0x45, 0x42, 0x50], 8)) {
    return "webp";
  }
  return null;
}

function looksLikeSvg(file: Blob, name: string, head: Uint8Array): boolean {
  if (file.type === "image/svg+xml" || /\.svgz?$/i.test(name)) {
    return true;
  }
  const text = new TextDecoder().decode(head).trimStart().toLowerCase();
  return text.startsWith("<svg") || (text.startsWith("<?xml") && text.includes("<svg"));
}

async function readHead(file: Blob): Promise<Uint8Array> {
  const slice = file.slice(0, 512);
  // Blob.arrayBuffer is missing in some older engines; FileReader always works.
  if (typeof slice.arrayBuffer === "function") {
    return new Uint8Array(await slice.arrayBuffer());
  }
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      resolve(new Uint8Array(reader.result as ArrayBuffer));
    };
    reader.onerror = () => {
      reject(reader.error ?? new Error("could not read the picture"));
    };
    reader.readAsArrayBuffer(slice);
  });
}

/**
 * Why a file cannot be a wallpaper, or null when it can. Only PNG, JPEG and WebP up to 8 MB are
 * taken; SVG is refused because it can carry scripts and links.
 */
export async function checkPicture(file: Blob, name = ""): Promise<PictureProblem | null> {
  if (file.size === 0) {
    return "empty";
  }
  const head = await readHead(file);
  if (looksLikeSvg(file, name, head)) {
    return "svg";
  }
  if (pictureFormat(head) === null) {
    return "type";
  }
  if (file.size > MAX_WALLPAPER_BYTES) {
    return "size";
  }
  return null;
}

/** Where the picture is kept. IndexedDB in the browser; tests pass one of their own. */
export interface PictureStore {
  get(): Promise<Blob | null>;
  put(picture: Blob): Promise<void>;
  remove(): Promise<void>;
}

const DB_NAME = "uggla-wallpaper";
const STORE = "pictures";
const KEY = "custom";

function request<T>(req: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    req.onsuccess = () => {
      resolve(req.result);
    };
    req.onerror = () => {
      reject(req.error ?? new Error("IndexedDB request failed"));
    };
  });
}

function openDatabase(): Promise<IDBDatabase> {
  if (typeof indexedDB === "undefined") {
    return Promise.reject(new Error("IndexedDB is not available"));
  }
  const open = indexedDB.open(DB_NAME, 1);
  open.onupgradeneeded = () => {
    open.result.createObjectStore(STORE);
  };
  return request(open);
}

async function withStore<T>(
  mode: IDBTransactionMode,
  run: (store: IDBObjectStore) => IDBRequest<T>,
): Promise<T> {
  const db = await openDatabase();
  try {
    const tx = db.transaction(STORE, mode);
    const done = new Promise<void>((resolve, reject) => {
      tx.oncomplete = () => {
        resolve();
      };
      tx.onerror = () => {
        reject(tx.error ?? new Error("IndexedDB transaction failed"));
      };
      tx.onabort = () => {
        reject(tx.error ?? new Error("IndexedDB transaction aborted"));
      };
    });
    const result = await request(run(tx.objectStore(STORE)));
    await done;
    return result;
  } finally {
    db.close();
  }
}

export const indexedDbPictureStore: PictureStore = {
  async get() {
    const value: unknown = await withStore("readonly", (store) => store.get(KEY));
    return value instanceof Blob ? value : null;
  },
  async put(picture) {
    await withStore("readwrite", (store) => store.put(picture, KEY));
  },
  async remove() {
    await withStore("readwrite", (store) => store.delete(KEY));
  },
};
