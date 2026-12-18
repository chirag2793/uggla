// Writes src/tokens/wallpapers.css from src/tokens/wallpapers.ts.
//
//   pnpm wallpapers:css
//
// src/tokens/wallpapers.test.ts fails while the stylesheet and the module disagree.
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { wallpaperStylesheet } from "../src/tokens/wallpapers";

const target = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "../src/tokens/wallpapers.css",
);
fs.writeFileSync(target, wallpaperStylesheet());
console.log(`wrote ${path.relative(process.cwd(), target)}`);
