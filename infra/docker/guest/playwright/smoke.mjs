// Playwright smoke test for the bot computer image (013-bot-computer).
//
//   node /usr/local/share/uggla/playwright-smoke.mjs [https://allowed.example/]
//
// Starts the image's Chromium through playwright-core with Playwright's defaults (which ask
// for --no-sandbox), drives a page as a person would, and checks that no Chromium process runs
// without its sandbox. With a URL it also loads that page through the egress proxy.
// Prints "playwright smoke ok" and exits 0 only when every check passed.
import { chromium } from 'playwright-core';
import { readdirSync, readFileSync } from 'node:fs';

const executablePath = process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH;
if (!executablePath) {
  throw new Error('PLAYWRIGHT_CHROMIUM_EXECUTABLE_PATH is not set');
}

function fail(message) {
  throw new Error(`playwright smoke failed: ${message}`);
}

// Command lines of every Chromium process this user can see.
function chromiumCommandLines() {
  const lines = [];
  for (const pid of readdirSync('/proc').filter((p) => /^\d+$/.test(p))) {
    let argv;
    try {
      // Chromium rewrites its children's titles into one string, so split on spaces too.
      argv = readFileSync(`/proc/${pid}/cmdline`).toString().split(/[\0\s]+/).filter(Boolean);
    } catch {
      continue; // the process ended
    }
    if (argv.length && argv[0].includes('chromium')) lines.push(argv);
  }
  return lines;
}

// Process ids of Chromium processes that do not have the pwrite shim loaded. Alpine 3.25's
// musl calls pwritev2, which Chromium's sandbox policy kills, so every Chromium process must
// have libuggla-pwritefix.so loaded (see the Dockerfile). The check reads the memory map, not
// the environment: Chromium's sandbox clears the environment of its renderers after they start.
function chromiumWithoutPwriteShim() {
  const missing = [];
  for (const pid of readdirSync('/proc').filter((p) => /^\d+$/.test(p))) {
    try {
      const argv = readFileSync(`/proc/${pid}/cmdline`).toString().split(/[\0\s]+/).filter(Boolean);
      if (!argv.length || !argv[0].includes('chromium')) continue;
      const maps = readFileSync(`/proc/${pid}/maps`).toString();
      if (!maps.includes('libuggla-pwritefix.so')) missing.push(pid);
    } catch {
      continue; // the process ended
    }
  }
  return missing;
}

const browser = await chromium.launch({ executablePath, headless: true });
try {
  const page = await browser.newPage();
  await page.setContent(`<!doctype html><title>smoke</title>
    <label>Name <input aria-label="Name"></label>
    <button onclick="document.querySelector('output').textContent = 'hello ' + document.querySelector('input').value">Greet</button>
    <output></output>`);
  await page.getByLabel('Name').fill('owl');
  await page.getByRole('button', { name: 'Greet' }).click();
  const said = await page.locator('output').textContent();
  if (said !== 'hello owl') fail(`the page said ${JSON.stringify(said)}`);

  const processes = chromiumCommandLines();
  const renderers = processes.filter((argv) => argv.includes('--type=renderer'));
  if (renderers.length === 0) fail('no renderer process was found');
  const unsandboxed = processes.filter((argv) =>
    argv.some((a) => a === '--no-sandbox' || a.startsWith('--no-sandbox=')),
  );
  if (unsandboxed.length > 0) fail(`a Chromium process runs with --no-sandbox: ${unsandboxed[0].join(' ')}`);

  const withoutShim = chromiumWithoutPwriteShim();
  if (withoutShim.length > 0) {
    fail(`Chromium processes ${withoutShim.join(', ')} do not have the pwrite shim loaded (LD_PRELOAD)`);
  }

  const url = process.argv[2];
  if (url) {
    const response = await page.goto(url, { waitUntil: 'load', timeout: 30_000 });
    if (!response || !response.ok()) fail(`${url} answered ${response ? response.status() : 'nothing'}`);
  }
} finally {
  await browser.close();
}
console.log('playwright smoke ok');
