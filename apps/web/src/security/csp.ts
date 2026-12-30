import cspConfig from "../../../../crates/uggla-agent/assets/csp.json" with { type: "json" };

export type CspProfile = "web" | "tauri";

export type CspDirectives = Readonly<Record<string, ReadonlyArray<string>>>;

export type SecurityHeaders = Readonly<Record<string, string>>;

interface CspConfigFile {
  readonly profiles: Readonly<Record<CspProfile, CspDirectives>>;
  readonly headers: Readonly<Record<string, string>>;
}

const parsedConfig: CspConfigFile = cspConfig;

const SENSITIVE_URL_PARAM_NAMES = new Set<string>([
  "token",
  "access_token",
  "id_token",
  "refresh_token",
  "session_token",
  "auth_token",
  "api_key",
  "apikey",
  "secret",
  "client_secret",
  "bearer",
  "jwt",
  "password",
  "private_key",
  "authorization",
]);

const SENSITIVE_FRAGMENT_REGEX =
  /(?:^|[?&#])(token|access_token|id_token|refresh_token|session_token|auth_token|api_key|apikey|secret|client_secret|bearer|jwt|password|private_key|authorization)=/i;

/**
 * Builds the serialized Content-Security-Policy header string for the given profile.
 */
export function buildCspHeader(profile: CspProfile): string {
  const directives = parsedConfig.profiles[profile];
  const entries = Object.entries(directives);
  if (entries.length === 0) {
    throw new Error(`CSP profile "${profile}" has no directives defined`);
  }

  return entries
    .map(([directive, sources]) =>
      sources.length > 0 ? `${directive} ${sources.join(" ")}` : directive,
    )
    .join("; ");
}

/**
 * Returns the full HTTP security headers map including Content-Security-Policy
 * for the requested runtime profile.
 */
export function getSecurityHeaders(profile: CspProfile): SecurityHeaders {
  return {
    ...parsedConfig.headers,
    "Content-Security-Policy": buildCspHeader(profile),
  };
}

function hasSensitiveSearchParams(params: URLSearchParams): boolean {
  for (const key of params.keys()) {
    if (SENSITIVE_URL_PARAM_NAMES.has(key.toLowerCase())) {
      return true;
    }
  }
  return false;
}

/**
 * Validates that a URL (absolute or relative) contains no auth tokens, secrets,
 * or credentials in its userinfo, query string, or hash fragment.
 * Fails closed (returns false) on malformed URLs.
 */
export function validateUrlHasNoTokens(url: string): boolean {
  if (url.trim().length === 0) {
    return false;
  }

  let parsed: URL;
  try {
    parsed = new URL(url, "https://uggla.invalid");
  } catch {
    return false;
  }

  if (parsed.username !== "" || parsed.password !== "") {
    return false;
  }

  if (hasSensitiveSearchParams(parsed.searchParams)) {
    return false;
  }

  if (parsed.hash.length > 1) {
    const rawFragment = parsed.hash.slice(1);
    if (SENSITIVE_FRAGMENT_REGEX.test(rawFragment)) {
      return false;
    }

    const fragmentQueryIndex = rawFragment.indexOf("?");
    const fragmentQuery =
      fragmentQueryIndex >= 0 ? rawFragment.slice(fragmentQueryIndex + 1) : rawFragment;
    if (hasSensitiveSearchParams(new URLSearchParams(fragmentQuery))) {
      return false;
    }
  }

  return true;
}

/**
 * Parses a serialized CSP header string into a directive -> sources map.
 */
export function parseCspDirectives(cspHeader: string): Record<string, string[]> {
  const result: Record<string, string[]> = {};
  for (const rawPart of cspHeader.split(";")) {
    const trimmed = rawPart.trim();
    if (trimmed.length === 0) {
      continue;
    }
    const tokens = trimmed.split(/\s+/);
    const directive = tokens[0];
    if (directive === undefined || directive.length === 0) {
      continue;
    }
    result[directive] = tokens.slice(1);
  }
  return result;
}
