import { describe, expect, it } from "vitest";
import { MAX_LENS_SURFACE_AREA } from "./lib/refraction-map";

describe("glass lens budget", () => {
  // Every lens is an SVG filter inside a backdrop-filter, redrawn whenever what lies behind it
  // changes. Raising the cap to 4M px put one on nearly every full-width pane.
  it("goes without a lens on a surface larger than about 1000 x 700 px", () => {
    expect(MAX_LENS_SURFACE_AREA).toBeLessThanOrEqual(720_000);
    expect(1440 * 900).toBeGreaterThan(MAX_LENS_SURFACE_AREA);
    expect(360 * 640).toBeLessThanOrEqual(MAX_LENS_SURFACE_AREA);
  });
});
