import { describe, expect, it } from "vitest";
import { decodeScreenFrame } from "./screenFrame";

function frame(source: number, format: number, w: number, h: number, image: number[]): Uint8Array {
  return Uint8Array.from([
    0x55,
    0x53,
    0x46,
    0x31,
    source,
    format,
    w >> 8,
    w & 0xff,
    h >> 8,
    h & 0xff,
    ...image,
  ]);
}

describe("decodeScreenFrame", () => {
  it("reads a desktop JPEG frame and its size", () => {
    const wire = frame(1, 1, 1280, 800, [0xff, 0xd8, 0xff]);
    const buffer = new ArrayBuffer(wire.length);
    new Uint8Array(buffer).set(wire);
    const decoded = decodeScreenFrame(buffer);
    expect(decoded).toMatchObject({
      source: "desktop",
      mimeType: "image/jpeg",
      width: 1280,
      height: 800,
    });
    expect(Array.from(decoded?.image ?? [])).toEqual([0xff, 0xd8, 0xff]);
  });

  it("reads a browser PNG frame from a view into a larger buffer", () => {
    const wire = frame(0, 0, 0, 0, [137, 80, 78, 71]);
    const padded = new Uint8Array(wire.length + 4);
    padded.set(wire, 4);
    const decoded = decodeScreenFrame(padded.subarray(4));
    expect(decoded?.source).toBe("browser");
    expect(decoded?.mimeType).toBe("image/png");
    expect(Array.from(decoded?.image ?? [])).toEqual([137, 80, 78, 71]);
  });

  it("rejects anything that is not a screen frame", () => {
    expect(decodeScreenFrame(new Uint8Array([1, 2, 3]))).toBeNull();
    expect(decodeScreenFrame(frame(7, 0, 1, 1, []))).toBeNull();
    expect(decodeScreenFrame(frame(0, 9, 1, 1, []))).toBeNull();
    const wrongMagic = frame(0, 0, 1, 1, []);
    wrongMagic[0] = 0;
    expect(decodeScreenFrame(wrongMagic)).toBeNull();
  });
});
