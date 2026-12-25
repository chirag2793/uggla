/**
 * Live View screen frames. The server sends each frame as one binary WebSocket message (see
 * `ScreenFrame` in `crates/uggla-sandbox/src/stream.rs`):
 *
 * - bytes 0..4: `USF1`
 * - byte 4: source, 0 browser page, 1 whole desktop
 * - byte 5: format, 0 PNG, 1 JPEG
 * - bytes 6..8 and 8..10: width and height, big-endian (0 when unknown)
 * - bytes 10..: the image
 */
export type ScreenSource = "browser" | "desktop";

export interface ScreenFrame {
  readonly source: ScreenSource;
  readonly mimeType: "image/png" | "image/jpeg";
  readonly width: number;
  readonly height: number;
  readonly image: Uint8Array;
}

/** Whether every pixel is black: a desktop with no window on it. False when it cannot be read. */
export function isAllBlack(pixels: Uint8ClampedArray): boolean {
  for (let i = 0; i < pixels.length; i += 4) {
    if ((pixels[i] ?? 0) > 8 || (pixels[i + 1] ?? 0) > 8 || (pixels[i + 2] ?? 0) > 8) {
      return false;
    }
  }
  return pixels.length > 0;
}

export function imageIsBlack(image: HTMLImageElement): boolean {
  try {
    const canvas = document.createElement("canvas");
    canvas.width = 160;
    canvas.height = 100;
    const ctx = canvas.getContext("2d", { willReadFrequently: true });
    if (!ctx) return false;
    ctx.imageSmoothingQuality = "high";
    ctx.drawImage(image, 0, 0, canvas.width, canvas.height);
    return isAllBlack(ctx.getImageData(0, 0, canvas.width, canvas.height).data);
  } catch {
    return false;
  }
}

const MAGIC = [0x55, 0x53, 0x46, 0x31]; // "USF1"
const HEADER_BYTES = 10;

export function decodeScreenFrame(data: ArrayBuffer | ArrayBufferView): ScreenFrame | null {
  const bytes =
    data instanceof ArrayBuffer
      ? new Uint8Array(data)
      : new Uint8Array(data.buffer, data.byteOffset, data.byteLength);
  if (bytes.length < HEADER_BYTES || MAGIC.some((b, i) => bytes[i] !== b)) {
    return null;
  }
  const source = bytes[4] === 0 ? "browser" : bytes[4] === 1 ? "desktop" : null;
  const mimeType = bytes[5] === 0 ? "image/png" : bytes[5] === 1 ? "image/jpeg" : null;
  if (source === null || mimeType === null) {
    return null;
  }
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  return {
    source,
    mimeType,
    width: view.getUint16(6),
    height: view.getUint16(8),
    image: bytes.subarray(HEADER_BYTES),
  };
}

export interface Box {
  readonly left: number;
  readonly top: number;
  readonly width: number;
  readonly height: number;
}

/**
 * Turns a click on the shown image into a point on the remote screen. The image is scaled to fit
 * Live View, so a click at its right edge must land at the screen's right edge (1279 on the
 * 1280x800 desktop), not at the edge of the smaller picture. Clicks just outside the picture are
 * clamped to it. Returns null when the picture's real size is not known yet.
 */
export function toScreenPoint(
  clientX: number,
  clientY: number,
  shown: Box,
  screenWidth: number,
  screenHeight: number,
): { x: number; y: number } | null {
  if (shown.width <= 0 || shown.height <= 0 || screenWidth <= 0 || screenHeight <= 0) {
    return null;
  }
  const fx = (clientX - shown.left) / shown.width;
  const fy = (clientY - shown.top) / shown.height;
  const clamp = (v: number, max: number): number => Math.min(max - 1, Math.max(0, Math.floor(v)));
  return { x: clamp(fx * screenWidth, screenWidth), y: clamp(fy * screenHeight, screenHeight) };
}

/**
 * Where the picture is drawn inside a box that shows it with `object-fit: contain`: as large as
 * fits, its shape kept, centred, with bars on two sides when the shapes differ.
 */
export function fitContain(box: Box, imageWidth: number, imageHeight: number): Box {
  if (box.width <= 0 || box.height <= 0 || imageWidth <= 0 || imageHeight <= 0) {
    return box;
  }
  const scale = Math.min(box.width / imageWidth, box.height / imageHeight);
  const width = imageWidth * scale;
  const height = imageHeight * scale;
  return {
    left: box.left + (box.width - width) / 2,
    top: box.top + (box.height - height) / 2,
    width,
    height,
  };
}

/** Whether a point lies on the drawn picture (not on the bars beside it). */
export function onPicture(clientX: number, clientY: number, drawn: Box): boolean {
  return (
    clientX >= drawn.left - 0.5 &&
    clientX <= drawn.left + drawn.width + 0.5 &&
    clientY >= drawn.top - 0.5 &&
    clientY <= drawn.top + drawn.height + 0.5
  );
}

/** Wheel movement in pixels, whatever unit the browser reported it in (lines in Firefox). */
export function wheelPixels(
  deltaX: number,
  deltaY: number,
  deltaMode: number,
): { dx: number; dy: number } {
  // WheelEvent.DOM_DELTA_LINE is 1 and DOM_DELTA_PAGE is 2.
  const scale = deltaMode === 1 ? 40 : deltaMode === 2 ? 800 : 1;
  return { dx: Math.round(deltaX * scale), dy: Math.round(deltaY * scale) };
}
