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
