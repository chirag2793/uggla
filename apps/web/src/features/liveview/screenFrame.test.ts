import { describe, expect, it } from "vitest";
import {
  decodeScreenFrame,
  fitContain,
  isAllBlack,
  onPicture,
  toScreenPoint,
  wheelPixels,
} from "./screenFrame";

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

describe("isAllBlack", () => {
  const pixels = (...rgb: number[][]) => Uint8ClampedArray.from(rgb.flatMap((c) => [...c, 255]));

  it("is true only when nothing at all is drawn", () => {
    expect(isAllBlack(pixels([0, 0, 0], [3, 2, 4]))).toBe(true);
    expect(isAllBlack(pixels([0, 0, 0], [0, 0, 90]))).toBe(false);
    expect(isAllBlack(pixels())).toBe(false);
  });
});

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

describe("toScreenPoint", () => {
  const shown = { left: 100, top: 50, width: 640, height: 400 };

  it("scales a click on the shown picture to the 1280x800 desktop", () => {
    expect(toScreenPoint(100, 50, shown, 1280, 800)).toEqual({ x: 0, y: 0 });
    expect(toScreenPoint(420, 250, shown, 1280, 800)).toEqual({ x: 640, y: 400 });
    expect(toScreenPoint(739, 449, shown, 1280, 800)).toEqual({ x: 1278, y: 798 });
  });

  it("clamps clicks just outside the picture to its edge", () => {
    expect(toScreenPoint(2000, 2000, shown, 1280, 800)).toEqual({ x: 1279, y: 799 });
    expect(toScreenPoint(0, 0, shown, 1280, 800)).toEqual({ x: 0, y: 0 });
  });

  it("gives up when the picture has no size yet", () => {
    expect(toScreenPoint(10, 10, { ...shown, width: 0 }, 1280, 800)).toBeNull();
    expect(toScreenPoint(10, 10, shown, 0, 0)).toBeNull();
  });
});

describe("fitContain", () => {
  it("keeps the desktop's shape in a box of another shape, centred", () => {
    // A tall phone-sized box: bars above and below.
    expect(fitContain({ left: 0, top: 0, width: 320, height: 400 }, 1280, 800)).toEqual({
      left: 0,
      top: 100,
      width: 320,
      height: 200,
    });
    // A wide box capped in height: bars left and right.
    expect(fitContain({ left: 10, top: 0, width: 1000, height: 400 }, 1280, 800)).toEqual({
      left: 190,
      top: 0,
      width: 640,
      height: 400,
    });
  });

  it("lands a click on the drawn picture at the right desktop pixel", () => {
    const drawn = fitContain({ left: 0, top: 0, width: 320, height: 400 }, 1280, 800);
    expect(toScreenPoint(160, 200, drawn, 1280, 800)).toEqual({ x: 640, y: 400 });
    expect(onPicture(160, 200, drawn)).toBe(true);
    // On the bar above the picture: not on the screen at all.
    expect(onPicture(160, 50, drawn)).toBe(false);
  });

  it("leaves a box alone when a size is unknown", () => {
    const box = { left: 1, top: 2, width: 3, height: 4 };
    expect(fitContain(box, 0, 0)).toBe(box);
  });
});

describe("wheelPixels", () => {
  it("passes pixels through and turns lines and pages into pixels", () => {
    expect(wheelPixels(0, 100.4, 0)).toEqual({ dx: 0, dy: 100 });
    expect(wheelPixels(0, 3, 1)).toEqual({ dx: 0, dy: 120 });
    expect(wheelPixels(-1, 0, 2)).toEqual({ dx: -800, dy: 0 });
  });
});
