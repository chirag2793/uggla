import fs from "node:fs";
import path from "node:path";
import zlib from "node:zlib";

const DIST_ASSETS = path.join(process.cwd(), "dist", "assets");

const BUDGETS = {
  entryJsGzipKb: 140,
  entryCssGzipKb: 55,
};

function gzipKb(filePath) {
  const bytes = fs.readFileSync(filePath);
  return zlib.gzipSync(bytes).length / 1024;
}

if (!fs.existsSync(DIST_ASSETS)) {
  console.error("dist/assets not found; run `pnpm build` first.");
  process.exit(1);
}

const files = fs.readdirSync(DIST_ASSETS);
const entryJs = files.find((f) => /^index-.*\.js$/.test(f));
const entryCss = files.find((f) => /^index-.*\.css$/.test(f));

if (!entryJs || !entryCss) {
  console.error("Could not locate index JS/CSS entry bundles in dist/assets.");
  process.exit(1);
}

const jsKb = gzipKb(path.join(DIST_ASSETS, entryJs));
const cssKb = gzipKb(path.join(DIST_ASSETS, entryCss));

console.log(
  `Bundle check (gzip): ${entryJs} = ${jsKb.toFixed(1)} KB (budget ${BUDGETS.entryJsGzipKb} KB), ${entryCss} = ${cssKb.toFixed(1)} KB (budget ${BUDGETS.entryCssGzipKb} KB)`,
);

let failed = false;
if (jsKb > BUDGETS.entryJsGzipKb) {
  console.error(`Entry JS exceeds budget: ${jsKb.toFixed(1)} > ${BUDGETS.entryJsGzipKb} KB`);
  failed = true;
}
if (cssKb > BUDGETS.entryCssGzipKb) {
  console.error(`Entry CSS exceeds budget: ${cssKb.toFixed(1)} > ${BUDGETS.entryCssGzipKb} KB`);
  failed = true;
}

process.exit(failed ? 1 : 0);
