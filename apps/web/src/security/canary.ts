export type StorageLike = Pick<Storage, "length" | "key" | "getItem">;

export type DomRootLike = Pick<Element, "innerHTML" | "textContent">;

export interface CanarySinks {
  readonly domRoots?: ReadonlyArray<DomRootLike>;
  readonly localStorage?: StorageLike | null;
  readonly sessionStorage?: StorageLike | null;
  readonly networkResponses?: ReadonlyArray<string>;
  readonly consoleLines?: ReadonlyArray<string>;
}

export type CanaryLeakSinkType =
  "dom.innerHTML" | "dom.textContent" | "localStorage" | "sessionStorage" | "network" | "console";

export interface CanaryFinding {
  readonly sink: CanaryLeakSinkType;
  readonly location: string;
}

export interface CanaryScanResult {
  readonly clean: boolean;
  readonly findings: ReadonlyArray<CanaryFinding>;
}

export interface StorageViolation {
  readonly storage: "localStorage" | "sessionStorage";
  readonly key: string;
  readonly reason: "disallowed-key" | "secret-pattern-in-value";
}

export interface StorageCleanResult {
  readonly clean: boolean;
  readonly violations: ReadonlyArray<StorageViolation>;
}

export interface StorageCleanOptions {
  readonly localStorage?: StorageLike | null;
  readonly sessionStorage?: StorageLike | null;
}

const ALLOWED_EXACT_STORAGE_KEYS = new Set<string>([
  "uggla.theme",
  "uggla.locale",
  "uggla.density",
  "uggla.wallpaper",
  "uggla.glass-strength",
  "uggla.glass-menus",
  "uggla.glass-lens",
  "uggla.wallpaper-drift",
  "uggla.timezone",
  // Display choices the person makes; none holds anything from a session.
  "uggla.interface-mode",
  "uggla.nav-collapsed",
  "uggla.update-skipped",
]);

const ALLOWED_DRAFT_KEY_PREFIX = "uggla.draft.";

const SECRET_VALUE_PATTERNS: ReadonlyArray<RegExp> = [
  // JWT
  /\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\b/,
  // Bearer header/token
  /\bBearer\s+[A-Za-z0-9._~+/=-]{8,}\b/i,
  // Common provider / API token prefixes
  /\b(?:sk-[A-Za-z0-9_-]{12,}|ghp_[A-Za-z0-9]{20,}|gho_[A-Za-z0-9]{20,}|xox[bp]-[A-Za-z0-9-]{12,}|AKIA[0-9A-Z]{16}|uggla_pat_[A-Za-z0-9_-]{8,})\b/,
  // PEM private key header
  /-----BEGIN [A-Z ]*PRIVATE KEY-----/,
  // JSON or key=value secret fields
  /"(?:token|access_token|refresh_token|id_token|session_token|secret|client_secret|password|apiKey|api_key)"\s*:\s*"[^"]+"/i,
];

function buildCanaryNeedles(canary: string): ReadonlyArray<string> {
  if (canary.length === 0) {
    throw new Error("Canary string must be non-empty");
  }
  const encoded = encodeURIComponent(canary);
  return encoded !== canary ? [canary, encoded] : [canary];
}

function containsCanary(value: string | null | undefined, needles: ReadonlyArray<string>): boolean {
  if (value === null || value === undefined || value.length === 0) {
    return false;
  }
  return needles.some((needle) => value.includes(needle));
}

function scanStorageForCanary(
  storage: StorageLike | null | undefined,
  sinkName: "localStorage" | "sessionStorage",
  needles: ReadonlyArray<string>,
  findings: CanaryFinding[],
): void {
  if (storage === null || storage === undefined) {
    return;
  }
  for (let i = 0; i < storage.length; i += 1) {
    const key = storage.key(i);
    if (key === null) {
      continue;
    }
    const value = storage.getItem(key);
    if (containsCanary(key, needles) || containsCanary(value, needles)) {
      findings.push({
        sink: sinkName,
        location: `${sinkName}[${key}]`,
      });
    }
  }
}

/**
 * Scans DOM roots, browser storage, network responses, and console/log lines
 * for accidental leakage of a canary secret value.
 */
export function scanForCanary(canary: string, sinks: CanarySinks = {}): CanaryScanResult {
  const needles = buildCanaryNeedles(canary);
  const findings: CanaryFinding[] = [];

  const defaultBody =
    typeof document !== "undefined" ? (document.body as DomRootLike | null) : null;
  const domRoots: ReadonlyArray<DomRootLike> =
    sinks.domRoots !== undefined ? sinks.domRoots : defaultBody !== null ? [defaultBody] : [];

  domRoots.forEach((root, index) => {
    if (containsCanary(root.innerHTML, needles)) {
      findings.push({
        sink: "dom.innerHTML",
        location: `domRoots[${String(index)}].innerHTML`,
      });
    }
    if (containsCanary(root.textContent, needles)) {
      findings.push({
        sink: "dom.textContent",
        location: `domRoots[${String(index)}].textContent`,
      });
    }
  });

  const localStore =
    sinks.localStorage !== undefined
      ? sinks.localStorage
      : typeof window !== "undefined"
        ? window.localStorage
        : null;
  scanStorageForCanary(localStore, "localStorage", needles, findings);

  const sessionStore =
    sinks.sessionStorage !== undefined
      ? sinks.sessionStorage
      : typeof window !== "undefined"
        ? window.sessionStorage
        : null;
  scanStorageForCanary(sessionStore, "sessionStorage", needles, findings);

  const responses = sinks.networkResponses ?? [];
  responses.forEach((body, index) => {
    if (containsCanary(body, needles)) {
      findings.push({
        sink: "network",
        location: `networkResponses[${String(index)}]`,
      });
    }
  });

  const consoleLines = sinks.consoleLines ?? [];
  consoleLines.forEach((line, index) => {
    if (containsCanary(line, needles)) {
      findings.push({
        sink: "console",
        location: `consoleLines[${String(index)}]`,
      });
    }
  });

  return {
    clean: findings.length === 0,
    findings,
  };
}

/**
 * Returns true if the storage key is an explicitly permitted Uggla UI preference
 * or draft key.
 */
export function isAllowedStorageKey(key: string): boolean {
  if (ALLOWED_EXACT_STORAGE_KEYS.has(key)) {
    return true;
  }
  return key.startsWith(ALLOWED_DRAFT_KEY_PREFIX) && key.length > ALLOWED_DRAFT_KEY_PREFIX.length;
}

function hasSecretPattern(value: string | null): boolean {
  if (value === null || value.length === 0) {
    return false;
  }
  return SECRET_VALUE_PATTERNS.some((pattern) => pattern.test(value));
}

function inspectStorage(
  storage: StorageLike | null | undefined,
  storageName: "localStorage" | "sessionStorage",
  violations: StorageViolation[],
): void {
  if (storage === null || storage === undefined) {
    return;
  }

  for (let i = 0; i < storage.length; i += 1) {
    const key = storage.key(i);
    if (key === null) {
      continue;
    }

    if (!isAllowedStorageKey(key)) {
      violations.push({
        storage: storageName,
        key,
        reason: "disallowed-key",
      });
    }

    const value = storage.getItem(key);
    if (hasSecretPattern(value)) {
      violations.push({
        storage: storageName,
        key,
        reason: "secret-pattern-in-value",
      });
    }
  }
}

/**
 * Checks localStorage and sessionStorage for disallowed keys or token/secret patterns.
 */
export function checkStorageClean(options: StorageCleanOptions = {}): StorageCleanResult {
  const violations: StorageViolation[] = [];

  const localStore =
    options.localStorage !== undefined
      ? options.localStorage
      : typeof window !== "undefined"
        ? window.localStorage
        : null;

  const sessionStore =
    options.sessionStorage !== undefined
      ? options.sessionStorage
      : typeof window !== "undefined"
        ? window.sessionStorage
        : null;

  inspectStorage(localStore, "localStorage", violations);
  inspectStorage(sessionStore, "sessionStorage", violations);

  return {
    clean: violations.length === 0,
    violations,
  };
}

/**
 * Asserts that localStorage and sessionStorage contain only allowed preference keys
 * and zero tokens or secret material. Throws an Error on any violation.
 */
export function assertStorageClean(options: StorageCleanOptions = {}): void {
  const result = checkStorageClean(options);
  if (!result.clean) {
    const summary = result.violations.map((v) => `${v.storage}[${v.key}]: ${v.reason}`).join("; ");
    throw new Error(`Browser storage hygiene violation(s): ${summary}`);
  }
}
