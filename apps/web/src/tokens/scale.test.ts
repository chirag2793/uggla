/* eslint-disable security/detect-non-literal-fs-filename -- Reads this repo's own stylesheets. */
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";

/**
 * Sizes come from the shared scale in tokens.css and polish.css, so two things that should match
 * do. A value that is really missing from the scale is added there, with a name.
 */
const SHEETS = ["src/tokens", "src/styles"].flatMap((dir) =>
  readdirSync(dir)
    .filter((name) => name.endsWith(".css"))
    .map((name) => ({
      name,
      // Comments go, their line breaks stay, so the reported lines are right.
      lines: readFileSync(join(dir, name), "utf8")
        .replace(/\/\*[\s\S]*?\*\//g, (comment) => comment.replace(/[^\n]/g, ""))
        .split("\n"),
    })),
);

function offenders(matches: (line: string) => boolean): string[] {
  return SHEETS.flatMap(({ name, lines }) =>
    lines.flatMap((line, index) =>
      matches(line) ? [`${name}:${String(index + 1)} ${line.trim()}`] : [],
    ),
  );
}

const LENGTH = /(?<![\w.-])(?!0(?:px|rem)?\b)\d*\.?\d+(?:px|rem)\b/;

describe("size scale", () => {
  it("takes every font size from a --text token, or a clamp() that follows the window", () => {
    expect(
      offenders((line) => /^\s*font-size:(?! clamp\()/.test(line) && LENGTH.test(line)),
    ).toEqual([]);
  });

  it("takes every corner from a --radius token", () => {
    expect(offenders((line) => /^\s*border[\w-]*-radius:/.test(line) && LENGTH.test(line))).toEqual(
      [],
    );
  });

  it("has one way to ease out and one spring", () => {
    expect(
      offenders((line) => line.includes("cubic-bezier(") && !/^\s*--ease-(out|spring):/.test(line)),
    ).toEqual([]);
  });

  it("does not add spacing that is off the --space scale", () => {
    // Older rules, most of them on the sign-in page, still have sizes of their own. This number
    // may go down, never up: use a --space token.
    const found = offenders((line) => {
      const value = /^\s*(?:padding|margin|(?:row-|column-)?gap)[\w-]*:(.*)/.exec(line)?.[1];
      return value !== undefined && LENGTH.test(value.replace(/(?<![\w.])[12]px\b/g, ""));
    });
    expect(found.length, found.join("\n")).toBeLessThanOrEqual(20);
  });
});
