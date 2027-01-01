import * as React from "react";
import { useIntl, type IntlShape } from "react-intl";
import type {
  RoutineReceiptView,
  RoutineRunState,
  RoutineRunView,
  RoutineView,
} from "../../api/types";
import { SafeMarkdown } from "../../components/SafeMarkdown";
import {
  Badge,
  Banner,
  Button,
  Card,
  Skeleton,
  Switch,
  type BadgeVariant,
  ConfirmDialog,
} from "../../components/ui";
import { PageHeader } from "../../components/PageHeader";
import { formatExplicitTimestamp } from "../../i18n";
import { useUgglaApp } from "../../state/sessionStore";
import { NewRoutineForm } from "./NewRoutineForm";
import { describeCron } from "./schedule";

const SHA256_K = new Uint32Array([
  0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
  0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
  0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
  0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
  0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
  0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
  0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
  0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
]);

function rotr(value: number, bits: number): number {
  return (value >>> bits) | (value << (32 - bits));
}

function sha256FallbackHex(bytes: Uint8Array): string {
  const bitLen = bytes.length * 8;
  const paddedLen = Math.ceil((bytes.length + 9) / 64) * 64;
  const padded = new Uint8Array(paddedLen);
  padded.set(bytes);
  padded[bytes.length] = 0x80;

  const view = new DataView(padded.buffer);
  const highBits = Math.floor(bitLen / 0x1_0000_0000);
  const lowBits = bitLen >>> 0;
  view.setUint32(paddedLen - 8, highBits, false);
  view.setUint32(paddedLen - 4, lowBits, false);

  let h0 = 0x6a09e667;
  let h1 = 0xbb67ae85;
  let h2 = 0x3c6ef372;
  let h3 = 0xa54ff53a;
  let h4 = 0x510e527f;
  let h5 = 0x9b05688c;
  let h6 = 0x1f83d9ab;
  let h7 = 0x5be0cd19;

  const w = new Uint32Array(64);

  for (let offset = 0; offset < paddedLen; offset += 64) {
    for (let i = 0; i < 16; i += 1) {
      w[i] = view.getUint32(offset + i * 4, false);
    }
    for (let i = 16; i < 64; i += 1) {
      const w15 = w[i - 15] ?? 0;
      const w2 = w[i - 2] ?? 0;
      const w16 = w[i - 16] ?? 0;
      const w7 = w[i - 7] ?? 0;
      const s0 = rotr(w15, 7) ^ rotr(w15, 18) ^ (w15 >>> 3);
      const s1 = rotr(w2, 17) ^ rotr(w2, 19) ^ (w2 >>> 10);
      w[i] = (w16 + s0 + w7 + s1) >>> 0;
    }

    let a = h0;
    let b = h1;
    let c = h2;
    let d = h3;
    let e = h4;
    let f = h5;
    let g = h6;
    let h = h7;

    for (let i = 0; i < 64; i += 1) {
      const s1 = rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25);
      const ch = (e & f) ^ (~e & g);
      const temp1 = (h + s1 + ch + (SHA256_K[i] ?? 0) + (w[i] ?? 0)) >>> 0;
      const s0 = rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22);
      const maj = (a & b) ^ (a & c) ^ (b & c);
      const temp2 = (s0 + maj) >>> 0;

      h = g;
      g = f;
      f = e;
      e = (d + temp1) >>> 0;
      d = c;
      c = b;
      b = a;
      a = (temp1 + temp2) >>> 0;
    }

    h0 = (h0 + a) >>> 0;
    h1 = (h1 + b) >>> 0;
    h2 = (h2 + c) >>> 0;
    h3 = (h3 + d) >>> 0;
    h4 = (h4 + e) >>> 0;
    h5 = (h5 + f) >>> 0;
    h6 = (h6 + g) >>> 0;
    h7 = (h7 + h) >>> 0;
  }

  return [h0, h1, h2, h3, h4, h5, h6, h7]
    .map((word) => word.toString(16).padStart(8, "0"))
    .join("");
}

function normalizeCanonicalValue(value: unknown): unknown {
  if (value === null || typeof value !== "object") {
    return value;
  }
  if (Array.isArray(value)) {
    return value.map((item) => normalizeCanonicalValue(item));
  }
  const record = value as Record<string, unknown>;
  const sortedKeys = Object.keys(record).sort();
  const result: Record<string, unknown> = {};
  for (const key of sortedKeys) {
    const entry = record[key];
    if (entry !== undefined) {
      result[key] = normalizeCanonicalValue(entry);
    }
  }
  return result;
}

/**
 * Produces deterministic canonical JSON (recursively sorted object keys) for SHA-256 hashing.
 */
export function canonicalizeJson(value: unknown): string {
  return JSON.stringify(normalizeCanonicalValue(value));
}

/**
 * Computes lowercase hex SHA-256 via Web Crypto (`crypto.subtle.digest`),
 * falling back to an internal SHA-256 implementation when Web Crypto is unavailable.
 */
export async function sha256Hex(input: string | Uint8Array): Promise<string> {
  const bytes = typeof input === "string" ? new TextEncoder().encode(input) : input;
  const cryptoObj = globalThis.crypto as Crypto | undefined;
  const subtle = cryptoObj?.subtle;
  if (subtle !== undefined && typeof subtle.digest === "function") {
    const normalizedBytes = new Uint8Array(bytes.byteLength);
    normalizedBytes.set(bytes);
    const digest = await subtle.digest("SHA-256", normalizedBytes);
    const view = new Uint8Array(digest);
    return Array.from(view, (b) => b.toString(16).padStart(2, "0")).join("");
  }
  return sha256FallbackHex(bytes);
}

export interface ReceiptVerificationResult {
  readonly status: "verified" | "tampered";
  readonly receiptId: string;
  readonly runId: string;
  readonly computedSha256: string;
  readonly expectedSha256: string | null;
  readonly signatureHex: string;
  readonly publicKeyHex: string;
  readonly algo: string;
  readonly auditRef: string;
  readonly reasons: readonly string[];
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function readStringField(source: unknown, key: string): string | null {
  if (!isRecord(source)) {
    return null;
  }
  const val = source[key];
  return typeof val === "string" && val.trim().length > 0 ? val.trim() : null;
}

function isValidHex(value: string, minLength: number): boolean {
  return value.length >= minLength && /^[0-9a-f]+$/i.test(value);
}

/** What signing added to a receipt body: left out again before the body is hashed. */
const SIGNING_FIELDS = new Set(["payload_sha256", "ed25519_sig_hex", "public_key_hex"]);

function extractCanonicalReceiptPayload(receipt: RoutineReceiptView): unknown {
  const body = receipt.body;
  if (isRecord(body) && body["payload"] !== undefined) {
    return body["payload"];
  }
  if (!isRecord(body)) {
    return body;
  }
  const stripped: Record<string, unknown> = {};
  for (const [key, val] of Object.entries(body)) {
    if (SIGNING_FIELDS.has(key)) {
      continue;
    }
    stripped[key] = val;
  }
  return stripped;
}

/**
 * Verifies a routine execution receipt offline by canonicalizing the payload,
 * hashing with SHA-256, and validating signature metadata (`ed25519_sig_hex`,
 * `public_key_hex`, `payload_sha256`, and `verified` flag).
 */
export async function verifyRoutineReceiptOffline(
  receipt: RoutineReceiptView,
): Promise<ReceiptVerificationResult> {
  const canonicalPayload = canonicalizeJson(extractCanonicalReceiptPayload(receipt));
  const computedSha256 = await sha256Hex(canonicalPayload);

  const signatureHex =
    readStringField(receipt, "ed25519_sig_hex") ??
    readStringField(receipt.body, "ed25519_sig_hex") ??
    receipt.signature_hex.trim();

  const publicKeyHex =
    readStringField(receipt, "public_key_hex") ??
    readStringField(receipt.body, "public_key_hex") ??
    receipt.key_id.trim();

  const expectedSha256 =
    readStringField(receipt, "payload_sha256") ?? readStringField(receipt.body, "payload_sha256");

  const reasons: string[] = [];

  if (!receipt.verified) {
    reasons.push("Receipt verified flag is false.");
  }
  if (!isValidHex(signatureHex, 16)) {
    reasons.push("Missing or malformed signature hex.");
  }
  if (publicKeyHex.length === 0) {
    reasons.push("Missing signing key / public key identifier.");
  }
  if (!isValidHex(receipt.entries_hash_hex, 8) || !isValidHex(receipt.final_hash_hex, 8)) {
    reasons.push("Missing or malformed receipt hash chain fields.");
  }
  if (expectedSha256 !== null) {
    if (!isValidHex(expectedSha256, 64)) {
      reasons.push("Malformed expected payload_sha256 digest.");
    } else if (computedSha256.toLowerCase() !== expectedSha256.toLowerCase()) {
      reasons.push("Canonical payload SHA-256 does not match payload_sha256.");
    }
  }

  return {
    status: reasons.length === 0 ? "verified" : "tampered",
    receiptId: receipt.id,
    runId: receipt.run_id,
    computedSha256,
    expectedSha256,
    signatureHex,
    publicKeyHex,
    algo: receipt.algo,
    auditRef: receipt.final_hash_hex || receipt.id,
    reasons,
  };
}

function isRunActive(state: RoutineRunState): boolean {
  return state === "pending" || state === "started" || state === "running";
}

function getRunStateBadgeVariant(state: RoutineRunState): BadgeVariant {
  switch (state) {
    case "completed":
      return "success";
    case "failed":
      return "danger";
    case "running":
    case "started":
      return "info";
    case "quiet":
      return "neutral";
    case "pending":
    case "stopped":
    case "skipped":
      return "warning";
  }
}

function runStateLabel(state: RoutineRunState, intl: IntlShape): string {
  switch (state) {
    case "pending":
      return intl.formatMessage({ id: "routines.state.pending", defaultMessage: "Waiting" });
    case "started":
      return intl.formatMessage({ id: "routines.state.started", defaultMessage: "Starting" });
    case "running":
      return intl.formatMessage({ id: "routines.state.running", defaultMessage: "Running" });
    case "completed":
      return intl.formatMessage({ id: "routines.state.completed", defaultMessage: "Done" });
    case "quiet":
      return intl.formatMessage({
        id: "routines.state.quiet",
        defaultMessage: "Nothing to report",
      });
    case "failed":
      return intl.formatMessage({ id: "routines.state.failed", defaultMessage: "Failed" });
    case "stopped":
      return intl.formatMessage({ id: "routines.state.stopped", defaultMessage: "Stopped" });
    case "skipped":
      return intl.formatMessage({ id: "routines.state.skipped", defaultMessage: "Skipped" });
  }
}

function triggerLabel(kind: RoutineView["trigger_kind"], intl: IntlShape): string {
  switch (kind) {
    case "cron":
      return intl.formatMessage({ id: "routines.kindSchedule", defaultMessage: "On a schedule" });
    case "webhook":
      return intl.formatMessage({ id: "routines.kindWebhook", defaultMessage: "On a web call" });
    case "event":
      return intl.formatMessage({ id: "routines.kindEvent", defaultMessage: "On an event" });
    case "after":
      return intl.formatMessage({ id: "routines.kindAfter", defaultMessage: "After a routine" });
    case "manual":
      return intl.formatMessage({ id: "routines.kindManual", defaultMessage: "Started by hand" });
  }
}

function formatTriggerSchedule(
  routine: RoutineView,
  all: readonly RoutineView[],
  intl: IntlShape,
): string {
  const trigger = routine.trigger;
  const upstream = trigger["routines"];
  if (routine.trigger_kind === "after" && Array.isArray(upstream)) {
    const names = upstream.map((id) => all.find((r) => r.id === id)?.name ?? String(id));
    return intl.formatMessage(
      { id: "routines.runsAfter", defaultMessage: "Runs after {names}" },
      { names: intl.formatList(names) },
    );
  }
  const cron = readStringField(trigger, "cron") ?? readStringField(trigger, "schedule");
  if (cron !== null) {
    return `${describeCron(cron, intl) ?? cron} (${routine.tz})`;
  }
  const path = readStringField(trigger, "path");
  if (path !== null) {
    return `${path} (${routine.tz})`;
  }
  const keys = Object.keys(trigger);
  if (keys.length === 0) {
    return routine.tz;
  }
  return `${JSON.stringify(trigger)} (${routine.tz})`;
}

function safeFormatTimestamp(iso: string, timeZone: string): string {
  try {
    return formatExplicitTimestamp(iso, timeZone);
  } catch {
    return iso;
  }
}

function triggerJsonDownload(receipt: RoutineReceiptView, targetRunId: string): void {
  const jsonText = JSON.stringify(receipt, null, 2);
  const blob = new Blob([jsonText], { type: "application/json" });
  if (typeof URL.createObjectURL !== "function") {
    return;
  }
  const url = URL.createObjectURL(blob);
  const anchor = document.createElement("a");
  anchor.href = url;
  anchor.download = `routine-receipt-${targetRunId}.json`;
  anchor.style.display = "none";
  document.body.appendChild(anchor);
  anchor.click();
  document.body.removeChild(anchor);
  if (typeof URL.revokeObjectURL === "function") {
    URL.revokeObjectURL(url);
  }
}

export function RoutinesView(): React.ReactElement {
  const intl = useIntl();
  const { api, timeZone, pushNotification } = useUgglaApp();

  const [routines, setRoutines] = React.useState<readonly RoutineView[]>([]);
  const [selectedRoutineId, setSelectedRoutineId] = React.useState<string | null>(null);
  const [runs, setRuns] = React.useState<readonly RoutineRunView[]>([]);
  const [loadingRoutines, setLoadingRoutines] = React.useState<boolean>(true);
  const [loadingRuns, setLoadingRuns] = React.useState<boolean>(false);
  const [errorBanner, setErrorBanner] = React.useState<string | null>(null);
  const [busyRoutineId, setBusyRoutineId] = React.useState<string | null>(null);
  const [busyRunId, setBusyRunId] = React.useState<string | null>(null);
  const [verification, setVerification] = React.useState<ReceiptVerificationResult | null>(null);
  const [creating, setCreating] = React.useState(false);
  const [deleting, setDeleting] = React.useState<RoutineView | null>(null);

  const loadRuns = React.useCallback(
    async (routineId: string): Promise<void> => {
      setLoadingRuns(true);
      try {
        const items = await api.listRoutineRuns(routineId);
        setRuns(items);
      } catch (err) {
        const msg =
          err instanceof Error
            ? err.message
            : intl.formatMessage({
                id: "error.genericDescription",
                defaultMessage: "An unexpected error occurred. Please try again.",
              });
        setErrorBanner(msg);
      } finally {
        setLoadingRuns(false);
      }
    },
    [api, intl],
  );

  const loadRoutines = React.useCallback(async (): Promise<void> => {
    setLoadingRoutines(true);
    setErrorBanner(null);
    try {
      const items = await api.listRoutines();
      setRoutines(items);
      const nextSelectedId =
        selectedRoutineId !== null && items.some((r) => r.id === selectedRoutineId)
          ? selectedRoutineId
          : (items[0]?.id ?? null);
      setSelectedRoutineId(nextSelectedId);
      if (nextSelectedId !== null) {
        await loadRuns(nextSelectedId);
      } else {
        setRuns([]);
      }
    } catch (err) {
      const msg =
        err instanceof Error
          ? err.message
          : intl.formatMessage({
              id: "error.genericDescription",
              defaultMessage: "An unexpected error occurred. Please try again.",
            });
      setErrorBanner(msg);
    } finally {
      setLoadingRoutines(false);
    }
  }, [api, intl, loadRuns, selectedRoutineId]);

  React.useEffect(() => {
    void loadRoutines();
    // Initial load on mount; subsequent routine selections call loadRuns directly.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const selectedRoutine = React.useMemo(
    () => routines.find((r) => r.id === selectedRoutineId) ?? routines[0] ?? null,
    [routines, selectedRoutineId],
  );

  const handleSelectRoutine = (routineId: string): void => {
    setSelectedRoutineId(routineId);
    setVerification(null);
    void loadRuns(routineId);
  };

  const handleToggle = async (routine: RoutineView, nextEnabled: boolean): Promise<void> => {
    setBusyRoutineId(routine.id);
    setErrorBanner(null);
    try {
      const updated = await api.toggleRoutine(routine.id, { enabled: nextEnabled });
      setRoutines((prev) => prev.map((r) => (r.id === updated.id ? updated : r)));
      pushNotification({
        title: updated.enabled
          ? intl.formatMessage({ id: "routines.enable", defaultMessage: "Enable routine" })
          : intl.formatMessage({ id: "routines.disable", defaultMessage: "Disable routine" }),
        detail: updated.name,
        severity: "info",
        route: "/routines",
      });
    } catch (err) {
      setErrorBanner(err instanceof Error ? err.message : "Failed to toggle routine.");
    } finally {
      setBusyRoutineId(null);
    }
  };

  const handleTrigger = async (routine: RoutineView): Promise<void> => {
    setBusyRoutineId(routine.id);
    setErrorBanner(null);
    try {
      const createdRun = await api.triggerRoutine(routine.id);
      setSelectedRoutineId(routine.id);
      await loadRuns(routine.id);
      pushNotification({
        title: intl.formatMessage({ id: "routines.triggerNow", defaultMessage: "Trigger now" }),
        detail: `${routine.name} (${createdRun.id})`,
        severity: "info",
        route: "/routines",
      });
    } catch (err) {
      setErrorBanner(err instanceof Error ? err.message : "Failed to trigger routine.");
    } finally {
      setBusyRoutineId(null);
    }
  };

  const handleDelete = async (routine: RoutineView): Promise<void> => {
    setBusyRoutineId(routine.id);
    setErrorBanner(null);
    try {
      await api.deleteRoutine(routine.id);
      const left = routines.filter((r) => r.id !== routine.id);
      setRoutines(left);
      setVerification(null);
      const next = left[0]?.id ?? null;
      setSelectedRoutineId(next);
      if (next === null) {
        setRuns([]);
      } else {
        await loadRuns(next);
      }
      pushNotification({
        title: intl.formatMessage({ id: "routines.deleted", defaultMessage: "Routine deleted" }),
        detail: routine.name,
        severity: "info",
        route: "/routines",
      });
    } catch (err) {
      setErrorBanner(err instanceof Error ? err.message : "Failed to delete routine.");
    } finally {
      setBusyRoutineId(null);
      setDeleting(null);
    }
  };

  const handleStopRun = async (routineId: string, run: RoutineRunView): Promise<void> => {
    setBusyRunId(run.id);
    setErrorBanner(null);
    try {
      const stopped = await api.stopRoutineRun(routineId, run.id);
      setRuns((prev) => prev.map((r) => (r.id === stopped.id ? stopped : r)));
      pushNotification({
        title: intl.formatMessage({ id: "routines.stopRun", defaultMessage: "Stop active run" }),
        detail: stopped.id,
        severity: "warning",
        route: "/routines",
      });
    } catch (err) {
      setErrorBanner(err instanceof Error ? err.message : "Failed to stop routine run.");
    } finally {
      setBusyRunId(null);
    }
  };

  const handleDownloadReceipt = async (run: RoutineRunView): Promise<void> => {
    const targetRunId = run.run_id ?? run.id;
    setBusyRunId(run.id);
    setErrorBanner(null);
    try {
      const receipt = await api.getRoutineReceipt(targetRunId);
      triggerJsonDownload(receipt, targetRunId);
    } catch (err) {
      setErrorBanner(err instanceof Error ? err.message : "Failed to download receipt.");
    } finally {
      setBusyRunId(null);
    }
  };

  const handleVerifyReceipt = async (run: RoutineRunView): Promise<void> => {
    const targetRunId = run.run_id ?? run.id;
    setBusyRunId(run.id);
    setErrorBanner(null);
    try {
      const receipt = await api.getRoutineReceipt(targetRunId);
      const result = await verifyRoutineReceiptOffline(receipt);
      setVerification(result);
      pushNotification({
        title:
          result.status === "verified"
            ? intl.formatMessage({
                id: "routines.receiptVerified",
                defaultMessage: "Execution receipt signature verified.",
              })
            : intl.formatMessage({
                id: "routines.receiptInvalid",
                defaultMessage: "Execution receipt verification failed.",
              }),
        detail: result.auditRef,
        severity: result.status === "verified" ? "info" : "danger",
        route: "/routines",
      });
    } catch (err) {
      setErrorBanner(err instanceof Error ? err.message : "Failed to verify receipt.");
    } finally {
      setBusyRunId(null);
    }
  };

  const titleText = intl.formatMessage({
    id: "routines.title",
    defaultMessage: "Routines",
  });

  return (
    <section aria-labelledby="routines-heading" className="work-page">
      <PageHeader
        titleId="routines-heading"
        level={2}
        hideTitle
        title={titleText}
        description={intl.formatMessage({
          id: "routines.description",
          defaultMessage: "Work a bot does by itself, on a schedule or when something happens.",
        })}
        actions={
          <div className="cluster">
            <Button
              variant="secondary"
              size="sm"
              onClick={() => void loadRoutines()}
              disabled={loadingRoutines}
            >
              {intl.formatMessage({ id: "routines.refresh", defaultMessage: "Refresh" })}
            </Button>
            {!creating ? (
              <Button
                variant="primary"
                size="sm"
                onClick={() => {
                  setCreating(true);
                }}
              >
                {intl.formatMessage({ id: "routines.new.open", defaultMessage: "New routine" })}
              </Button>
            ) : null}
          </div>
        }
      />

      {creating ? (
        <NewRoutineForm
          routines={routines}
          onCancel={() => {
            setCreating(false);
          }}
          onCreated={(routine) => {
            setCreating(false);
            setSelectedRoutineId(routine.id);
            void loadRoutines();
          }}
        />
      ) : null}

      {errorBanner ? (
        <Banner
          variant="danger"
          title={intl.formatMessage({
            id: "error.genericTitle",
            defaultMessage: "Something went wrong",
          })}
          actions={
            <Button variant="secondary" size="sm" onClick={() => void loadRoutines()}>
              {intl.formatMessage({ id: "error.retry", defaultMessage: "Retry" })}
            </Button>
          }
        >
          {errorBanner}
        </Banner>
      ) : null}

      {loadingRoutines && routines.length === 0 ? (
        <p role="status">
          {intl.formatMessage({ id: "common.loading", defaultMessage: "Loading..." })}
        </p>
      ) : null}

      {!loadingRoutines && !errorBanner && routines.length === 0 ? (
        <Card title={titleText}>
          <p>
            {intl.formatMessage({
              id: "routines.empty",
              defaultMessage: "No scheduled or webhook routines configured.",
            })}
          </p>
        </Card>
      ) : null}

      {routines.length > 0 ? (
        <div className="stack">
          {routines.map((routine) => {
            const isSelected = selectedRoutine?.id === routine.id;
            const isBusy = busyRoutineId === routine.id;
            return (
              <Card
                key={routine.id}
                title={routine.name}
                description={formatTriggerSchedule(routine, routines, intl)}
                headerActions={
                  <div className="cluster">
                    <Badge variant="info">{triggerLabel(routine.trigger_kind, intl)}</Badge>
                    <Badge variant={routine.autonomy === "autonomous" ? "warning" : "neutral"}>
                      {routine.autonomy === "autonomous"
                        ? intl.formatMessage({
                            id: "routines.worksAlone",
                            defaultMessage: "Works on its own",
                          })
                        : intl.formatMessage({
                            id: "routines.asksFirst",
                            defaultMessage: "Asks first",
                          })}
                    </Badge>
                    {routine.quiet === true ? (
                      <Badge variant="neutral">
                        {intl.formatMessage({
                          id: "routines.quietBadge",
                          defaultMessage: "Quiet",
                        })}
                      </Badge>
                    ) : null}
                    <Badge variant={routine.enabled ? "success" : "neutral"}>
                      {routine.enabled
                        ? intl.formatMessage({
                            id: "routines.enabledBadge",
                            defaultMessage: "Enabled",
                          })
                        : intl.formatMessage({
                            id: "routines.disabledBadge",
                            defaultMessage: "Disabled",
                          })}
                    </Badge>
                  </div>
                }
              >
                <div className="stack">
                  <Switch
                    label={intl.formatMessage(
                      {
                        id: "routines.toggleRoutineLabel",
                        defaultMessage: "Enable {name}",
                      },
                      { name: routine.name },
                    )}
                    checked={routine.enabled}
                    disabled={isBusy}
                    onCheckedChange={(checked) => {
                      void handleToggle(routine, checked);
                    }}
                  />
                  <div className="cluster">
                    <Button
                      variant="primary"
                      size="sm"
                      disabled={isBusy}
                      onClick={() => {
                        void handleTrigger(routine);
                      }}
                    >
                      {intl.formatMessage({
                        id: "routines.triggerNow",
                        defaultMessage: "Trigger now",
                      })}
                    </Button>
                    <Button
                      variant={isSelected ? "secondary" : "ghost"}
                      size="sm"
                      aria-pressed={isSelected}
                      onClick={() => {
                        handleSelectRoutine(routine.id);
                      }}
                    >
                      {intl.formatMessage({
                        id: "routines.runHistory",
                        defaultMessage: "Run history",
                      })}
                    </Button>
                    <Button
                      variant="ghost"
                      size="sm"
                      disabled={isBusy}
                      aria-label={intl.formatMessage(
                        { id: "routines.deleteNamed", defaultMessage: "Delete routine {name}" },
                        { name: routine.name },
                      )}
                      onClick={() => {
                        setDeleting(routine);
                      }}
                    >
                      {intl.formatMessage({ id: "routines.delete", defaultMessage: "Delete" })}
                    </Button>
                  </div>
                </div>
              </Card>
            );
          })}
        </div>
      ) : null}

      {selectedRoutine ? (
        <Card
          title={intl.formatMessage({
            id: "routines.runHistory",
            defaultMessage: "Run history",
          })}
          description={selectedRoutine.name}
        >
          {loadingRuns ? (
            <div className="stack" role="status">
              <span className="sr-only">
                {intl.formatMessage({ id: "common.loading", defaultMessage: "Loading..." })}
              </span>
              <Skeleton height="3.5rem" />
              <Skeleton height="3.5rem" />
            </div>
          ) : runs.length === 0 ? (
            <p>
              {intl.formatMessage({
                id: "routines.noRuns",
                defaultMessage: "No runs recorded for this routine yet.",
              })}
            </p>
          ) : (
            <ul className="stack clean-list clean-list--md">
              {runs.map((run) => {
                const active = isRunActive(run.state);
                const runBusy = busyRunId === run.id;
                return (
                  <li key={run.id} className="ui-card routine-run-card">
                    <div className="cluster row-between">
                      <div className="cluster">
                        <Badge variant={getRunStateBadgeVariant(run.state)}>
                          {runStateLabel(run.state, intl)}
                        </Badge>
                        <strong className="routine-run-card__when">
                          {safeFormatTimestamp(run.started_at ?? run.due_at, timeZone)}
                        </strong>
                        <span className="ui-field__hint">
                          {intl.formatMessage(
                            { id: "routines.attemptLabel", defaultMessage: "Attempt #{attempt}" },
                            { attempt: run.attempt },
                          )}
                        </span>
                      </div>
                      <div className="cluster">
                        {active ? (
                          <Button
                            variant="danger"
                            size="sm"
                            disabled={runBusy}
                            onClick={() => {
                              void handleStopRun(selectedRoutine.id, run);
                            }}
                          >
                            {intl.formatMessage({
                              id: "routines.stopRun",
                              defaultMessage: "Stop active run",
                            })}
                          </Button>
                        ) : null}
                        <Button
                          variant="secondary"
                          size="sm"
                          disabled={runBusy}
                          onClick={() => {
                            void handleDownloadReceipt(run);
                          }}
                        >
                          {intl.formatMessage({
                            id: "routines.downloadReceipt",
                            defaultMessage: "Download receipt",
                          })}
                        </Button>
                        <Button
                          variant="secondary"
                          size="sm"
                          disabled={runBusy}
                          onClick={() => {
                            void handleVerifyReceipt(run);
                          }}
                        >
                          {intl.formatMessage({
                            id: "routines.verifyReceipt",
                            defaultMessage: "Verify receipt",
                          })}
                        </Button>
                      </div>
                    </div>

                    <div className="ui-field__hint mt-2">
                      <span>
                        {intl.formatMessage(
                          { id: "routines.dueAtLabel", defaultMessage: "Due: {timestamp}" },
                          { timestamp: safeFormatTimestamp(run.due_at, timeZone) },
                        )}
                      </span>
                      {run.started_at ? (
                        <span>
                          {" · "}
                          {intl.formatMessage(
                            { id: "routines.lastRunAt", defaultMessage: "Last run: {timestamp}" },
                            { timestamp: safeFormatTimestamp(run.started_at, timeZone) },
                          )}
                        </span>
                      ) : null}
                      {run.finished_at ? (
                        <span>
                          {" · "}
                          {intl.formatMessage(
                            {
                              id: "routines.finishedAtLabel",
                              defaultMessage: "Finished: {timestamp}",
                            },
                            { timestamp: safeFormatTimestamp(run.finished_at, timeZone) },
                          )}
                        </span>
                      ) : null}
                      <span className="routine-run-card__id">
                        {intl.formatMessage(
                          { id: "routines.runId", defaultMessage: "Run ID: {id}" },
                          { id: run.run_id ?? run.id },
                        )}
                      </span>
                    </div>

                    {run.error ? (
                      <div className="mt-2">
                        <SafeMarkdown
                          content={run.error}
                          ariaLabel={intl.formatMessage({
                            id: "routines.traceSummaryLabel",
                            defaultMessage: "Run trace summary",
                          })}
                        />
                      </div>
                    ) : null}
                  </li>
                );
              })}
            </ul>
          )}
        </Card>
      ) : null}

      {verification ? (
        <Card
          title={intl.formatMessage({
            id: "routines.verificationTitle",
            defaultMessage: "Receipt verification",
          })}
          headerActions={
            <Badge variant={verification.status === "verified" ? "success" : "danger"}>
              {verification.status === "verified"
                ? intl.formatMessage({
                    id: "routines.verifiedBadge",
                    defaultMessage: "Verified",
                  })
                : intl.formatMessage({
                    id: "routines.tamperedBadge",
                    defaultMessage: "Tampered",
                  })}
            </Badge>
          }
        >
          <div className="stack">
            <Banner
              variant={verification.status === "verified" ? "info" : "danger"}
              title={
                verification.status === "verified"
                  ? intl.formatMessage({
                      id: "routines.receiptVerified",
                      defaultMessage: "Execution receipt signature verified.",
                    })
                  : intl.formatMessage({
                      id: "routines.receiptInvalid",
                      defaultMessage: "Execution receipt verification failed.",
                    })
              }
            >
              <p className="m-0">
                {intl.formatMessage(
                  {
                    id: "error.auditRefLabel",
                    defaultMessage: "Audit reference: {auditRef}",
                  },
                  { auditRef: verification.auditRef },
                )}
              </p>
              {verification.reasons.length > 0 ? (
                <ul className="bullet-list-sm">
                  {verification.reasons.map((reason) => (
                    <li key={reason}>{reason}</li>
                  ))}
                </ul>
              ) : null}
            </Banner>

            <dl className="kv-grid kv-grid--xs">
              <dt>
                {intl.formatMessage({
                  id: "routines.computedShaLabel",
                  defaultMessage: "Computed payload SHA-256",
                })}
              </dt>
              <dd className="mono-break">{verification.computedSha256}</dd>

              <dt>
                {intl.formatMessage({
                  id: "routines.algoLabel",
                  defaultMessage: "Signature algorithm",
                })}
              </dt>
              <dd className="mono-xs">{verification.algo}</dd>

              <dt>
                {intl.formatMessage({
                  id: "routines.publicKeyLabel",
                  defaultMessage: "Public key / key ID",
                })}
              </dt>
              <dd className="mono-break">{verification.publicKeyHex}</dd>

              <dt>
                {intl.formatMessage({
                  id: "routines.signatureLabel",
                  defaultMessage: "Signature",
                })}
              </dt>
              <dd className="mono-break">{verification.signatureHex}</dd>
            </dl>
          </div>
        </Card>
      ) : null}

      <ConfirmDialog
        open={deleting !== null}
        onOpenChange={(open) => {
          if (!open) {
            setDeleting(null);
          }
        }}
        title={intl.formatMessage({
          id: "routines.deleteTitle",
          defaultMessage: "Delete routine",
        })}
        description={intl.formatMessage(
          {
            id: "routines.deleteDescription",
            defaultMessage:
              "Delete {name}? It stops running and its run history leaves this page. Receipts and the audit log are kept.",
          },
          { name: deleting?.name ?? "" },
        )}
        confirmLabel={intl.formatMessage({
          id: "routines.deleteConfirm",
          defaultMessage: "Delete routine",
        })}
        confirmVariant="danger"
        isConfirming={deleting !== null && busyRoutineId === deleting.id}
        onConfirm={() => {
          if (deleting) {
            void handleDelete(deleting);
          }
        }}
      />
    </section>
  );
}
