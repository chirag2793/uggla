import "@testing-library/jest-dom/vitest";
import { cleanup } from "@testing-library/react";
import { afterEach, beforeEach } from "vitest";

// jsdom has no ResizeObserver or matchMedia; every browser the app supports has both, and the
// Glassy UI components use them. These stand-ins observe nothing and match no media query.
if (typeof globalThis.ResizeObserver !== "function") {
  class NoopResizeObserver {
    observe(): void {}
    unobserve(): void {}
    disconnect(): void {}
  }
  globalThis.ResizeObserver = NoopResizeObserver;
}

if (typeof window !== "undefined" && typeof window.matchMedia !== "function") {
  Object.defineProperty(window, "matchMedia", {
    configurable: true,
    writable: true,
    value: (query: string): MediaQueryList =>
      ({
        matches: false,
        media: query,
        onchange: null,
        addEventListener: () => {},
        removeEventListener: () => {},
        dispatchEvent: () => false,
      }) as unknown as MediaQueryList,
  });
}

// jsdom also lacks DOMMatrix and DOMPoint, which the glass tab indicator uses to measure. jsdom
// lays nothing out, so a 2D affine stand-in is enough; a CSS transform string is read as none.
if (typeof globalThis.DOMMatrix !== "function") {
  class AffineMatrix {
    constructor(
      readonly a = 1,
      readonly b = 0,
      readonly c = 0,
      readonly d = 1,
      readonly e = 0,
      readonly f = 0,
    ) {}
    multiply(o: AffineMatrix): AffineMatrix {
      return new AffineMatrix(
        this.a * o.a + this.c * o.b,
        this.b * o.a + this.d * o.b,
        this.a * o.c + this.c * o.d,
        this.b * o.c + this.d * o.d,
        this.a * o.e + this.c * o.f + this.e,
        this.b * o.e + this.d * o.f + this.f,
      );
    }
    translate(x = 0, y = 0): AffineMatrix {
      return this.multiply(new AffineMatrix(1, 0, 0, 1, x, y));
    }
    scale(x = 1, y = x): AffineMatrix {
      return this.multiply(new AffineMatrix(x, 0, 0, y, 0, 0));
    }
  }
  // A CSS transform string is ignored: jsdom computes none.
  const Matrix = function () {
    return new AffineMatrix();
  };
  class Point {
    constructor(
      readonly x = 0,
      readonly y = 0,
    ) {}
    matrixTransform(m: AffineMatrix): Point {
      return new Point(m.a * this.x + m.c * this.y + m.e, m.b * this.x + m.d * this.y + m.f);
    }
  }
  globalThis.DOMMatrix = Matrix as unknown as typeof DOMMatrix;
  globalThis.DOMPoint = Point as unknown as typeof DOMPoint;
}

// jsdom's computed style leaves the transform properties empty; browsers always give a value.
if (typeof window !== "undefined") {
  const computedStyle = window.getComputedStyle.bind(window);
  window.getComputedStyle = (element: Element, pseudo?: string | null): CSSStyleDeclaration => {
    const style = computedStyle(element, pseudo);
    const defaults = {
      translate: "none",
      scale: "none",
      rotate: "none",
      transformOrigin: "0px 0px",
    };
    for (const [property, value] of Object.entries(defaults) as Array<
      [keyof typeof defaults, string]
    >) {
      if (!style[property]) {
        Object.defineProperty(style, property, { configurable: true, value });
      }
    }
    return style;
  };
}

// jsdom has no canvas and logs an error each time one is asked for.
if (typeof HTMLCanvasElement !== "undefined") {
  HTMLCanvasElement.prototype.getContext = () => null;
}

// React only logs a list without keys, and only once per place, so the test that draws it would
// still pass. Every test therefore fails on one.
const KEY_WARNING = /unique "key" prop|two children with the same key/;
let keyWarnings: string[] = [];
const logError = console.error;
console.error = (...args: unknown[]): void => {
  if (typeof args[0] === "string" && KEY_WARNING.test(args[0])) {
    keyWarnings.push(args.map(String).join(" "));
  }
  logError(...args);
};

beforeEach(() => {
  keyWarnings = [];
});

afterEach(() => {
  cleanup();
  const seen = keyWarnings;
  keyWarnings = [];
  if (seen.length > 0) {
    throw new Error(`React warned about keys: ${seen.join("\n")}`);
  }
});
