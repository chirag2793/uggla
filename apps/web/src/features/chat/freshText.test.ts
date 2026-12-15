import { describe, expect, it } from "vitest";
import { markArrivals } from "./freshText";

function reply(html: string): HTMLElement {
  const root = document.createElement("div");
  root.innerHTML = html;
  return root;
}

const fresh = (root: HTMLElement): string[] =>
  [...root.querySelectorAll(".fresh-text")].map((s) => s.textContent);

describe("markArrivals", () => {
  it("wraps only what arrived, each piece with its own place in the fade", () => {
    const root = reply("<p>Hello <strong>big</strong> world</p>");
    markArrivals(
      root,
      [
        { from: 6, at: 900 },
        { from: 9, at: 1000 },
      ],
      1000,
    );
    expect(fresh(root)).toEqual(["big", " world"]);
    const delays = [...root.querySelectorAll<HTMLElement>(".fresh-text")].map(
      (s) => s.style.animationDelay,
    );
    expect(delays).toEqual(["-100ms", "0ms"]);
    expect(root.textContent).toBe("Hello big world");
  });

  it("splits one run of text between two arrivals, and can be run again", () => {
    const root = reply("<p>abcdef</p>");
    const arrivals = [
      { from: 2, at: 0 },
      { from: 4, at: 0 },
    ];
    markArrivals(root, arrivals, 0);
    markArrivals(root, arrivals, 0);
    expect(fresh(root)).toEqual(["cd", "ef"]);
    expect(root.textContent).toBe("abcdef");
  });

  it("leaves nothing wrapped once every piece has faded in", () => {
    const root = reply("<p>abc</p>");
    markArrivals(root, [{ from: 0, at: 0 }], 0);
    markArrivals(root, [], 500);
    expect(root.innerHTML).toBe("<p>abc</p>");
  });
});
