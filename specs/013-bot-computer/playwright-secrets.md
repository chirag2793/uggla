# Vault secrets and Playwright-started browsers (013-bot-computer)

Status: plan, not built. Written with the Playwright guest image change.

## The question

A bot can now drive Chromium two ways:

1. **The computer's own browser**, started by `sandboxd`, through the `browser_*` tools. DevTools
   runs over a private pipe that only `sandboxd` holds. Saved secrets reach a page only through
   `browser_type` with a `secret_handle`: the vault releases the secret for one origin, `sandboxd`
   types it, and it never appears in a snapshot, a log or the model's context.
2. **A browser a script starts**, such as Playwright run from `shell_exec`. The script owns that
   browser's DevTools pipe completely.

Can saved secrets be used in the second kind?

## The answer: not safely, and this change does not try

Whatever fills a field in a browser the script controls, the script can read it back:
`page.inputValue()`, `page.route()` reading the request body, `page.evaluate()` on the field, a
response listener, or a screenshot. The script's output goes to the model, and the model's
instructions can come from any page it reads. So a secret filled into a script-driven browser is
a secret handed to the model. No wrapper, proxy rule or flag changes that, because the script and
the browser are on the same side.

Substituting the secret on the network instead (the script types a placeholder and the egress
proxy swaps it) does not work either: HTTPS goes through the proxy as a `CONNECT` tunnel and the
proxy never sees the form body. Opening that tunnel would mean a man-in-the-middle certificate
inside the computer, which is a larger risk than the one it solves.

## What stays true now

- The vault releases a secret only to `sandboxd`'s fill path (`Message::FillSecret`), only for the
  bound origin, and only into `sandboxd`'s own browser. Nothing in the Playwright change touches
  that path, and no environment variable, file or tool gives a script a secret.
- Since the DevTools pipe change, the bot's shell cannot attach to `sandboxd`'s browser, so a
  script cannot read a field that `sandboxd` filled.

## Plan

1. **Signed-in checks run in the computer's own browser.** The `browser_*` tools now hover, press
   keys, scroll, wait, take screenshots, upload and use tabs, so a test that needs a saved login
   runs there, with origin-bound fill and the usual approval for `SecretUse`.
2. **Scripts get test accounts, not secrets.** When a Playwright suite needs to sign in, the owner
   gives the bot a dedicated test account as an ordinary workspace file or environment value,
   knowing the bot can read it. The docs and the bot's guidance say so plainly; the vault is not
   involved.
3. **Later, if wanted: a session hand-off for test accounts only.** The owner marks a vault item
   as "may be used by scripts". After `sandboxd` signs in with it, the bot can ask for that
   origin's cookies as a Playwright `storageState` file. This releases a session, not the
   password: it is scoped to one origin, expires, is audited as `SecretUse` and waits for approval
   each time. The model can still read that session while it lasts, which is why it is limited to
   items the owner marked. Not built; needs its own spec and threat-model rows.

## What is not claimed

The wrapper keeps Chromium's sandbox on for Playwright launches that go through it. A script that
starts `/usr/lib/chromium/chromium` itself, with `--no-sandbox`, can still turn the sandbox off for
its own browser. That browser holds no saved secrets, and the container (no network interface,
read-only root, no root user, seccomp) remains the boundary.
