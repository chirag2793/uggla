import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const css = readFileSync("src/tokens/components.css", "utf8");

/** The declarations of the first rule whose selector is exactly `selector`. */
function rule(selector: string): string {
  const start = css.indexOf(`\n${selector} {`);
  expect(start, `${selector} rule`).toBeGreaterThanOrEqual(0);
  return css.slice(start, css.indexOf("}", start));
}

describe("banner actions", () => {
  it("keeps the actions at full opacity, so a primary button stays at 4.5:1", () => {
    expect(rule(".ui-banner .lg-alert-description")).toMatch(/opacity:\s*1;/);
  });

  it("softens the message text, not the whole description", () => {
    expect(rule(".ui-banner__body")).toMatch(/opacity:\s*0\.82;/);
  });
});
