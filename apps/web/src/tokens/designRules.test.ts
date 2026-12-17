/* eslint-disable security/detect-non-literal-fs-filename -- Walks the repo's own source tree; no user input. */
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";

/**
 * Design rules that are cheap to check by reading the source:
 * - Colours come from tokens (`tokens.css`), never from hex or rgb literals in components.
 *   Third-party brand marks are the one exception.
 * - Icons come from lucide-react; no emoji used as icons.
 */
const ROOT = join(process.cwd(), "src");
const BRAND_MARKS = new Set(["features/connectors/catalog.tsx"]);

function sourceFiles(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const full = join(dir, name);
    if (statSync(full).isDirectory()) {
      // Generated code, the avatar pack and Glassy UI's registry source (src/components/glassyui,
      // installed by the shadcn CLI) are copied in, not written here. Glassy UI colours itself
      // from its own --lg-* tokens, which tailwind.css and glass.css point at the theme tokens.
      return name === "generated" ||
        name === "__tests__" ||
        name === "avatars" ||
        name === "glassyui"
        ? []
        : sourceFiles(full);
    }
    const isSource = /\.(tsx|ts)$/.test(name) && !/\.(test|stories)\./.test(name);
    return isSource ? [full] : [];
  });
}

const files = [...sourceFiles(join(ROOT, "features")), ...sourceFiles(join(ROOT, "components"))]
  .map((full) => ({
    rel: full.slice(ROOT.length + 1).replace(/\\/g, "/"),
    text: readFileSync(full, "utf8"),
  }))
  .filter((f) => !BRAND_MARKS.has(f.rel));

describe("design rules", () => {
  it("uses colour tokens, not hex or rgb literals", () => {
    const offenders = files
      .filter((f) =>
        /(^|[^&\w])#[0-9a-fA-F]{3,8}\b|\brgba?\(/.test(f.text.replace(/\/\/.*$/gm, "")),
      )
      .map((f) => f.rel);
    expect(offenders).toEqual([]);
  });

  it("keeps literal colours out of the stylesheets, so every theme reaches every element", () => {
    // These define the themes themselves (tokens, polish overrides, the sign-in page's own
    // light and dark sets, the glass wallpapers generated from wallpapers.ts) or the brand
    // colours of the avatars.
    const DEFINE_COLOURS = new Set(["tokens.css", "polish.css", "login.css", "wallpapers.css"]);
    // Literals that are the same in every theme on purpose: a mask only uses alpha, the dialog
    // scrim darkens whatever is behind it, and a brand logo (connectors.css) needs a white tile.
    const ALLOWED = [
      /mask-image:/,
      /^\s*#000 (calc|3rem)/,
      /background-color:\s*rgb\(15 23 42 \/ 0\.65\)/,
    ];
    const dir = join(ROOT, "tokens");
    const offenders = readdirSync(dir)
      .filter((name) => name.endsWith(".css") && !DEFINE_COLOURS.has(name))
      .flatMap((name) =>
        readFileSync(join(dir, name), "utf8")
          .split("\n")
          .map((line, index) => ({ name, line, index: index + 1 }))
          .filter(
            ({ line }) =>
              /(^|[^&\w-])#[0-9a-fA-F]{3,8}\b|\brgba?\(|\bhsla?\(/.test(line) &&
              !ALLOWED.some((re) => re.test(line)) &&
              !(name === "connectors.css" && /^\s*background:\s*#fff;/.test(line)),
          )
          .map(({ name: n, index, line }) => `${n}:${String(index)} ${line.trim()}`),
      );
    expect(offenders).toEqual([]);
  });

  it("keeps literal colours out of the app's own Tailwind and glass styles", () => {
    // The palette is defined once, in tokens.css; these files only point at its variables.
    const dir = join(ROOT, "styles");
    const offenders = readdirSync(dir)
      .filter((name) => name.endsWith(".css"))
      .flatMap((name) =>
        readFileSync(join(dir, name), "utf8")
          .split("\n")
          .map((line, index) => ({ name, line, index: index + 1 }))
          .filter(({ line }) => /(^|[^&\w-])#[0-9a-fA-F]{3,8}\b|\brgba?\(|\bhsla?\(/.test(line))
          .map(({ name: n, index, line }) => `${n}:${String(index)} ${line.trim()}`),
      );
    expect(offenders).toEqual([]);
  });

  it("opens dialogs through GlassDialog, not a direct Radix dialog", () => {
    const offenders = files
      .filter((f) => f.text.includes("@radix-ui/react-dialog"))
      .map((f) => f.rel);
    expect(offenders).toEqual([]);
  });

  it("clears Glassy centring on sheets and keeps blur off the live desktop", () => {
    const css = readFileSync(join(ROOT, "styles/glass.css"), "utf8");
    expect(css).toContain(".lg-dialog-content:is(.bot-panel, .file-drawer)");
    expect(css).toContain("translate: none");
    expect(css).toMatch(/\.chat-computer[\s\S]*backdrop-filter:\s*none/);
    expect(css).toContain('[class^="liveview"]');
  });

  it("uses lucide icons, not emoji", () => {
    const offenders = files
      .filter((f) => /\p{Extended_Pictographic}/u.test(f.text))
      .map((f) => f.rel);
    expect(offenders).toEqual([]);
  });
});
