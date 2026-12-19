import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import zlib from "node:zlib";

/**
 * Gzip budgets for what a first visit downloads and what a view adds.
 *
 * - entry: the one module script index.html loads, and the stylesheet it links;
 * - vendor: each `vendor-*` chunk (see manualChunks in vite.config.ts) and all of them together;
 * - lazy: every other script, i.e. the views and helpers loaded when they are first needed,
 *   each one and all of them together.
 *
 * The numbers are the sizes at the time of writing plus about 20%, so a change that grows a
 * chunk by a fifth fails here instead of being noticed by a user on a slow connection.
 */
export const BUDGETS = {
  entryJsGzipKb: 140,
  entryCssGzipKb: 55,
  vendorGzipKb: {
    "vendor-react": 90,
    "vendor-tanstack": 45,
    "vendor-radix": 40,
    "vendor-intl": 22,
    "vendor-icons": 10,
  },
  /** A vendor chunk that is not listed above (a new manualChunks entry). */
  vendorDefaultGzipKb: 40,
  vendorTotalGzipKb: 190,
  lazyEachGzipKb: 32,
  lazyTotalGzipKb: 110,
};

function gzipKb(filePath) {
  return zlib.gzipSync(fs.readFileSync(filePath)).length / 1024;
}

/** The entry script and stylesheet, read from the built index.html rather than guessed by name. */
export function entryFiles(distDir) {
  const htmlPath = path.join(distDir, "index.html");
  if (!fs.existsSync(htmlPath)) {
    throw new Error(`${htmlPath} not found; run \`pnpm build\` first.`);
  }
  const html = fs.readFileSync(htmlPath, "utf8");
  const tags = html.match(/<(?:script|link)\b[^>]*>/gi) ?? [];
  let js = null;
  let css = null;
  for (const tag of tags) {
    const url = /(?:src|href)=["']([^"']+)["']/i.exec(tag)?.[1];
    if (!url || !url.includes("/assets/")) {
      continue;
    }
    const file = path.basename(url);
    if (/^<script\b/i.test(tag) && /type=["']module["']/i.test(tag)) {
      js = file;
    } else if (/^<link\b/i.test(tag) && /rel=["']stylesheet["']/i.test(tag)) {
      css = file;
    }
  }
  if (!js || !css) {
    throw new Error("index.html does not name an entry module script and a stylesheet.");
  }
  return { js, css };
}

/** Sizes every script and stylesheet in dist/assets and holds them to the budgets. */
export function checkBundle(distDir, budgets = BUDGETS) {
  const assets = path.join(distDir, "assets");
  if (!fs.existsSync(assets)) {
    throw new Error(`${assets} not found; run \`pnpm build\` first.`);
  }
  const entry = entryFiles(distDir);
  const lines = [];
  const failures = [];
  const check = (label, kb, budget) => {
    lines.push(`${label} = ${kb.toFixed(1)} KB (budget ${String(budget)} KB)`);
    if (kb > budget) {
      failures.push(`${label} exceeds its budget: ${kb.toFixed(1)} > ${String(budget)} KB`);
    }
  };

  const scripts = fs.readdirSync(assets).filter((f) => f.endsWith(".js"));
  for (const required of [entry.js, entry.css]) {
    if (!fs.existsSync(path.join(assets, required))) {
      throw new Error(`index.html names ${required}, which is not in dist/assets.`);
    }
  }
  check(`entry ${entry.js}`, gzipKb(path.join(assets, entry.js)), budgets.entryJsGzipKb);
  check(`entry ${entry.css}`, gzipKb(path.join(assets, entry.css)), budgets.entryCssGzipKb);

  let vendorTotal = 0;
  let lazyTotal = 0;
  for (const file of scripts.filter((f) => f !== entry.js).sort()) {
    const kb = gzipKb(path.join(assets, file));
    if (file.startsWith("vendor-")) {
      const name = /^(vendor-[a-z0-9]+)-/.exec(file)?.[1] ?? file;
      check(`vendor ${file}`, kb, budgets.vendorGzipKb[name] ?? budgets.vendorDefaultGzipKb);
      vendorTotal += kb;
    } else {
      check(`lazy ${file}`, kb, budgets.lazyEachGzipKb);
      lazyTotal += kb;
    }
  }
  check("vendor chunks together", vendorTotal, budgets.vendorTotalGzipKb);
  check("lazy chunks together", lazyTotal, budgets.lazyTotalGzipKb);
  return { lines, failures };
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  try {
    const { lines, failures } = checkBundle(path.join(process.cwd(), "dist"));
    console.log(`Bundle check (gzip):\n  ${lines.join("\n  ")}`);
    for (const failure of failures) {
      console.error(failure);
    }
    process.exit(failures.length > 0 ? 1 : 0);
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    process.exit(1);
  }
}
