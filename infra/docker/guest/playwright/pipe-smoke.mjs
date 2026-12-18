// DevTools pipe smoke test for the bot computer image (013-bot-computer).
//
//   node /usr/local/share/uggla/devtools-pipe-smoke.mjs
//
// Starts the image's Chromium the way sandboxd does (sandboxd's flags, DevTools over a private
// pipe on descriptors 3 and 4, no port), opens a page and reads it back over that pipe. It fails
// if the browser cannot be driven, or if Chromium's own sandbox killed any process (a line
// "seccomp-bpf failure" on its stderr), for example because libc made a system call that
// Chromium's policy does not allow. Prints the page text and "sandbox kills: 0" on success.
import { spawn } from 'node:child_process';
const args = ['--headless=new','--disable-gpu','--disable-dev-shm-usage','--no-first-run','--no-default-browser-check',
  '--remote-debugging-pipe','--proxy-bypass-list=<-loopback>','--block-new-web-contents','--disable-extensions',
  '--disable-background-networking','--disable-sync','--disable-breakpad','--crash-dumps-dir=/tmp/crashpad','--mute-audio',
  '--hide-scrollbars','--window-size=1280,800','--proxy-server=http://127.0.0.1:3128','--user-data-dir=/workspace/.chrome-profile','about:blank'];
const child = spawn('/usr/lib/chromium/chromium', args, { stdio: ['ignore','ignore','pipe','pipe','pipe'] });
let err = ''; child.stderr.on('data', d => { err += d; });
let buf = '';
const waiters = new Map();
child.stdio[4].on('data', d => { buf += d; let i; while ((i = buf.indexOf('\0')) >= 0) { const m = JSON.parse(buf.slice(0, i)); buf = buf.slice(i + 1); waiters.get(m.id)?.(m); } });
let id = 0;
const send = (method, params = {}, sessionId) => new Promise((res, rej) => { const n = ++id; const t = setTimeout(() => rej(new Error('timeout ' + method)), 20000); waiters.set(n, m => { clearTimeout(t); res(m); }); child.stdio[3].write(JSON.stringify({ id: n, method, params, ...(sessionId ? { sessionId } : {}) }) + '\0'); });
child.on('exit', c => { if (c !== null && !done) { console.log('chromium exited early', c, err.split('\n').filter(l => /CRASHING|FATAL/.test(l)).slice(0,2).join(' | ')); process.exit(2); } });
let done = false;
try {
  const v = await send('Browser.getVersion');
  console.log('product:', v.result.product);
  const t = await send('Target.createTarget', { url: 'data:text/html,<title>pipe</title><p id=x>ok</p>' });
  const a = await send('Target.attachToTarget', { targetId: t.result.targetId, flatten: true });
  let r; for (let i = 0; i < 20; i++) { r = await send('Runtime.evaluate', { expression: 'document.getElementById("x")?.textContent ?? null', returnByValue: true }, a.result.sessionId); if (r.result?.result?.value === 'ok') break; await new Promise(z => setTimeout(z, 250)); }
  console.log('page text over pipe:', r.result.result.value);
  const crashed = err.split('\n').filter(l => /CRASHING|FATAL/.test(l));
  console.log('sandbox kills:', crashed.length);
  done = true; child.kill();
  process.exit(r.result.result.value === 'ok' && crashed.length === 0 ? 0 : 1);
} catch (e) { console.log('FAIL', e.message, err.split('\n').filter(l => /CRASHING|FATAL/.test(l)).slice(0,2).join(' | ')); done = true; child.kill(); process.exit(1); }
