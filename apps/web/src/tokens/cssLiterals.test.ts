/* eslint-disable security/detect-non-literal-fs-filename -- Reads this repo's own stylesheets. */
import fs from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";

const SRC = path.resolve(__dirname, "..");
const TOKEN_DIR = path.join(SRC, "tokens");

describe("stylesheet literals", () => {
  it("uses --radius-full in glass.css instead of 999px pills", () => {
    // Older stylesheets still carry 999px from before this work; only glass.css is held to the token.
    const glass = fs.readFileSync(path.join(SRC, "styles", "glass.css"), "utf8");
    expect(glass).not.toMatch(/border-radius:\s*999px/);
  });

  it("does not repeat a palette colour as a literal in the login tokens", () => {
    const login = fs.readFileSync(path.join(TOKEN_DIR, "login.css"), "utf8");
    expect(login).not.toMatch(/:\s*#ffffff;/i);
    expect(login).not.toMatch(/--login-button:\s*#1a56db/i);
  });

  it("keeps every palette colour defined once, in tokens.css", () => {
    const tokens = fs.readFileSync(path.join(TOKEN_DIR, "tokens.css"), "utf8");
    const defs = [...tokens.matchAll(/^\s*(--palette-[a-z-]+):/gm)].map((m) => m[1]);
    expect(new Set(defs).size).toBe(defs.length);
  });
});
