/* eslint-disable security/detect-non-literal-fs-filename -- Writes and reads a throw-away dist in the OS temp directory. */
import { randomBytes } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { BUDGETS, checkBundle, entryFiles } from "../../scripts/check-bundle-size.mjs";

const roots: string[] = [];

/** A dist whose files gzip to about the sizes given (random bytes do not compress). */
function fakeDist(files: Record<string, number>, html?: string): string {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "uggla-dist-"));
  roots.push(root);
  const assets = path.join(root, "assets");
  fs.mkdirSync(assets);
  for (const [name, kb] of Object.entries(files)) {
    fs.writeFileSync(path.join(assets, name), randomBytes(Math.round(kb * 1024)));
  }
  fs.writeFileSync(
    path.join(root, "index.html"),
    html ??
      `<html><head>
        <script src="/theme-boot.js"></script>
        <script type="module" crossorigin src="/assets/index-AAAAAAAA.js"></script>
        <link rel="modulepreload" crossorigin href="/assets/vendor-react-BBBBBBBB.js">
        <link rel="stylesheet" crossorigin href="/assets/index-CCCCCCCC.css">
      </head></html>`,
  );
  return root;
}

const OK = {
  "index-AAAAAAAA.js": 100,
  "index-CCCCCCCC.css": 40,
  "vendor-react-BBBBBBBB.js": 70,
  "UsageView-DDDDDDDD.js": 5,
};

afterEach(() => {
  for (const root of roots.splice(0)) {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

describe("bundle budgets", () => {
  it("passes a bundle inside every budget", () => {
    expect(checkBundle(fakeDist(OK)).failures).toEqual([]);
  });

  it("finds the entry in index.html, not by a file called index-*.js", () => {
    // A lazy chunk that happens to be called index-*.js must not be taken for the entry.
    const dist = fakeDist(
      { ...OK, "index-ZZZZZZZZ.js": 1 },
      `<script type="module" src="/assets/index-AAAAAAAA.js"></script>
       <link rel="stylesheet" href="/assets/index-CCCCCCCC.css">`,
    );
    expect(entryFiles(dist)).toEqual({ js: "index-AAAAAAAA.js", css: "index-CCCCCCCC.css" });
    expect(checkBundle(dist).lines.some((l) => l.startsWith("lazy index-ZZZZZZZZ.js"))).toBe(true);
  });

  it("fails when the entry names a file that is not there", () => {
    expect(() => checkBundle(fakeDist({ "index-CCCCCCCC.css": 1 }))).toThrow(/index-AAAAAAAA/);
  });

  it("fails when index.html has no entry", () => {
    expect(() => entryFiles(fakeDist(OK, "<html></html>"))).toThrow(/entry/);
  });

  it("fails a vendor chunk over its own budget", () => {
    const { failures } = checkBundle(
      fakeDist({
        ...OK,
        "vendor-react-BBBBBBBB.js": (BUDGETS.vendorGzipKb["vendor-react"] ?? 0) + 5,
      }),
    );
    expect(failures.join("\n")).toMatch(/vendor vendor-react-BBBBBBBB\.js exceeds/);
  });

  it("holds a vendor chunk it has no name for to the default budget", () => {
    const { failures } = checkBundle(
      fakeDist({ ...OK, "vendor-newlib-EEEEEEEE.js": BUDGETS.vendorDefaultGzipKb + 5 }),
    );
    expect(failures.join("\n")).toMatch(/vendor vendor-newlib-EEEEEEEE\.js exceeds/);
  });

  it("fails one lazy chunk over the per-chunk budget", () => {
    const { failures } = checkBundle(
      fakeDist({ ...OK, "ChartsView-FFFFFFFF.js": BUDGETS.lazyEachGzipKb + 5 }),
    );
    expect(failures.join("\n")).toMatch(/lazy ChartsView-FFFFFFFF\.js exceeds/);
  });

  it("fails lazy chunks that are each small but too big together", () => {
    const many = Object.fromEntries(
      Array.from({ length: 10 }, (_, i) => [`View${String(i)}-GGGGGGGG.js`, 14]),
    );
    const { failures } = checkBundle(fakeDist({ ...OK, ...many }));
    expect(failures.join("\n")).toMatch(/lazy chunks together exceeds/);
    expect(failures.join("\n")).not.toMatch(/lazy View0-GGGGGGGG\.js exceeds/);
  });

  it("fails an entry script over its budget", () => {
    const { failures } = checkBundle(
      fakeDist({ ...OK, "index-AAAAAAAA.js": BUDGETS.entryJsGzipKb + 5 }),
    );
    expect(failures.join("\n")).toMatch(/entry index-AAAAAAAA\.js exceeds/);
  });

  it("holds the real build to the budgets when there is one", () => {
    const dist = path.join(process.cwd(), "dist");
    if (!fs.existsSync(path.join(dist, "index.html"))) {
      return;
    }
    expect(checkBundle(dist).failures).toEqual([]);
  });
});
