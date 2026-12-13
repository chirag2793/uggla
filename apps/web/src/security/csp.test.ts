import { describe, expect, it } from "vitest";
import {
  buildCspHeader,
  getSecurityHeaders,
  parseCspDirectives,
  validateUrlHasNoTokens,
} from "./csp.ts";

describe("CSP & Security Headers", () => {
  it("builds strict web CSP without unsafe-eval or unsafe-inline scripts", () => {
    const csp = buildCspHeader("web");
    const directives = parseCspDirectives(csp);

    expect(csp).not.toContain("'unsafe-eval'");
    expect(directives["default-src"]).toEqual(["'self'"]);
    expect(directives["script-src"]).toEqual(["'self'"]);
    expect(directives["script-src"]).not.toContain("'unsafe-inline'");
    expect(directives["script-src"]).not.toContain("'unsafe-eval'");
    expect(directives["style-src"]).toEqual(["'self'", "'unsafe-inline'"]);
    expect(directives["img-src"]).toEqual(["'self'", "data:", "blob:"]);
    expect(directives["font-src"]).toEqual(["'self'"]);
    expect(directives["connect-src"]).toEqual(["'self'", "ws:", "wss:"]);
    expect(directives["object-src"]).toEqual(["'none'"]);
    expect(directives["base-uri"]).toEqual(["'self'"]);
    expect(directives["form-action"]).toEqual(["'self'"]);
    expect(directives["frame-ancestors"]).toEqual(["'none'"]);
    expect(directives["require-trusted-types-for"]).toEqual(["'script'"]);
    expect(directives["trusted-types"]).toEqual(["dompurify", "default"]);
  });

  it("builds strict tauri CSP allowing only tauri frame-ancestors and IPC connections", () => {
    const csp = buildCspHeader("tauri");
    const directives = parseCspDirectives(csp);

    expect(csp).not.toContain("'unsafe-eval'");
    expect(directives["script-src"]).toEqual(["'self'"]);
    expect(directives["script-src"]).not.toContain("'unsafe-inline'");
    expect(directives["object-src"]).toEqual(["'none'"]);
    expect(directives["frame-ancestors"]).toEqual(["'self'", "tauri://localhost"]);
    expect(directives["connect-src"]).toEqual([
      "'self'",
      "ipc:",
      "http://ipc.localhost",
      "ws:",
      "wss:",
    ]);
    expect(directives["require-trusted-types-for"]).toEqual(["'script'"]);
    expect(directives["trusted-types"]).toEqual(["dompurify", "default"]);
  });

  it("returns complete security headers map for both profiles", () => {
    const webHeaders = getSecurityHeaders("web");
    expect(webHeaders["X-Content-Type-Options"]).toBe("nosniff");
    expect(webHeaders["Referrer-Policy"]).toBe("no-referrer");
    expect(webHeaders["X-Frame-Options"]).toBe("DENY");
    expect(webHeaders["Cross-Origin-Opener-Policy"]).toBe("same-origin");
    expect(webHeaders["Permissions-Policy"]).toBe("camera=(), geolocation=(), payment=()");
    expect(webHeaders["Content-Security-Policy"]).toBe(buildCspHeader("web"));

    const tauriHeaders = getSecurityHeaders("tauri");
    expect(tauriHeaders["X-Content-Type-Options"]).toBe("nosniff");
    expect(tauriHeaders["Content-Security-Policy"]).toBe(buildCspHeader("tauri"));
  });
});

describe("validateUrlHasNoTokens", () => {
  it("accepts clean application URLs", () => {
    expect(validateUrlHasNoTokens("https://app.uggla.dev/chat/bot-1?view=timeline")).toBe(true);
    expect(validateUrlHasNoTokens("/approvals/req-123?tab=details#summary")).toBe(true);
    expect(validateUrlHasNoTokens("https://localhost:5173/routines?limit=25")).toBe(true);
  });

  it("rejects URLs containing tokens or secrets in query strings", () => {
    expect(validateUrlHasNoTokens("https://app.uggla.dev/auth?token=secret123")).toBe(false);
    expect(validateUrlHasNoTokens("/chat?bot=1&TOKEN=abc")).toBe(false);
    expect(validateUrlHasNoTokens("https://app.uggla.dev/?api_key=sk-123")).toBe(false);
    expect(validateUrlHasNoTokens("https://app.uggla.dev/?refresh_token=xyz")).toBe(false);
  });

  it("rejects URLs containing tokens in hash fragments", () => {
    expect(validateUrlHasNoTokens("https://app.uggla.dev/#access_token=abc")).toBe(false);
    expect(validateUrlHasNoTokens("https://app.uggla.dev/#/callback?id_token=jwt.here")).toBe(
      false,
    );
    expect(validateUrlHasNoTokens("/#token=leaked&state=ok")).toBe(false);
  });

  it("rejects URLs with embedded credentials or malformed inputs", () => {
    expect(validateUrlHasNoTokens("https://user:pass@app.uggla.dev/")).toBe(false);
    expect(validateUrlHasNoTokens("https://user@app.uggla.dev/")).toBe(false);
    expect(validateUrlHasNoTokens("")).toBe(false);
    expect(validateUrlHasNoTokens("   ")).toBe(false);
    expect(validateUrlHasNoTokens("http://[::1")).toBe(false);
  });

  it("handles fragments with query strings and empty CSP segments in parseCspDirectives", () => {
    expect(validateUrlHasNoTokens("https://app.uggla.dev/#section")).toBe(true);
    expect(validateUrlHasNoTokens("https://app.uggla.dev/#/view?tab=logs")).toBe(true);
    expect(validateUrlHasNoTokens("https://app.uggla.dev/#/view?apiKey=x&token=leak")).toBe(false);
    expect(validateUrlHasNoTokens("https://app.uggla.dev/#foo=1&bearer=secret")).toBe(false);

    const parsed = parseCspDirectives("default-src 'self'; ;   ; upgrade-insecure-requests;");
    expect(parsed).toEqual({
      "default-src": ["'self'"],
      "upgrade-insecure-requests": [],
    });
  });
});

describe("tokens hidden by encoding", () => {
  it("rejects a percent-encoded token name wherever it sits in the fragment", () => {
    expect(validateUrlHasNoTokens("/#%74oken=abc")).toBe(false);
    expect(validateUrlHasNoTokens("/#/callback?%74oken=abc")).toBe(false);
    expect(validateUrlHasNoTokens("/#state=ok&%74oken=abc")).toBe(false);
  });

  it("rejects a password given without a user name", () => {
    expect(validateUrlHasNoTokens("https://:secret@app.uggla.dev/")).toBe(false);
  });
});

describe("parseCspDirectives spacing", () => {
  it("treats any run of white space as one separator", () => {
    expect(parseCspDirectives("  img-src   'self' \n data:  ;script-src\t'self'")).toEqual({
      "img-src": ["'self'", "data:"],
      "script-src": ["'self'"],
    });
  });
});
