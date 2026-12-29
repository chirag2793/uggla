import { createHash } from "node:crypto";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { ApprovalView } from "../../api/types";
import type { PlatformCapabilities } from "../../platform";
import {
  buildSignedApprovalPayload,
  isApprovalExpired,
  isHighRiskClass,
  isOneAtATime,
  normalizeOrigin,
} from "./decision";

function approval(over: Partial<ApprovalView> = {}): ApprovalView {
  return {
    id: "11111111-1111-4111-8111-111111111111",
    run_id: "22222222-2222-4222-8222-222222222222",
    step_no: 1,
    request_hash_hex: "abcd",
    summary: "Send an email",
    risk_class: "medium",
    origin: "https://Example.com:8443/path",
    tainted: false,
    state: "pending",
    decision_scope: null,
    expires_at: "2999-01-01T00:00:00Z",
    ...over,
  };
}

function platform(
  kind: PlatformCapabilities["kind"],
  confirmed: boolean,
  reason?: string,
): PlatformCapabilities {
  return {
    kind,
    onVoiceTranscript: () => () => {},
    requestBiometricConfirm: () =>
      Promise.resolve({
        confirmed,
        method: confirmed ? "biometric" : "unsupported",
        ...(reason === undefined ? {} : { reason }),
      }),
    registerPushNotifications: () => Promise.resolve({ registered: false }),
    registerHotkeys: () => Promise.resolve({ registered: [] }),
  } as unknown as PlatformCapabilities;
}

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("approval decisions", () => {
  it("signs the same digest with the built-in hash as with the browser's", async () => {
    const cases = [
      { id: "a", hash: "b", approve: true, scope: "once" as const },
      // Long enough that the padding spills into a second block (over 55 bytes).
      { id: "a".repeat(40), hash: "b".repeat(40), approve: false, scope: "run" as const },
    ];
    for (const c of cases) {
      const text = `${c.id}:${c.hash}:${c.approve ? "approve" : "deny"}:${c.scope}`;
      const expected = createHash("sha256").update(text).digest("hex");
      const run = (): ReturnType<typeof buildSignedApprovalPayload> =>
        buildSignedApprovalPayload({
          approval: approval({ id: c.id, request_hash_hex: c.hash }),
          approve: c.approve,
          scope: c.scope,
          platformCapabilities: platform("web", false),
        });
      expect((await run()).decisionDigestHex).toBe(expected);
      // A page without WebCrypto (an insecure context) uses a hash written in the app.
      vi.stubGlobal("crypto", {});
      expect((await run()).decisionDigestHex).toBe(expected);
      vi.unstubAllGlobals();
    }
  });

  it("asks for a biometric confirmation in the desktop and phone apps", async () => {
    const declined = await buildSignedApprovalPayload({
      approval: approval(),
      approve: true,
      scope: "once",
      platformCapabilities: platform("tauri-desktop", false, "Cancelled"),
    });
    expect(declined).toEqual({ ok: false, biometricVerified: false, reason: "Cancelled" });

    const noReason = await buildSignedApprovalPayload({
      approval: approval(),
      approve: false,
      scope: "once",
      platformCapabilities: platform("tauri-mobile", false),
    });
    expect(noReason.reason).toBe("Biometric confirmation declined");

    const confirmed = await buildSignedApprovalPayload({
      approval: approval(),
      approve: true,
      scope: "once",
      platformCapabilities: platform("tauri-mobile", true),
    });
    expect(confirmed.ok).toBe(true);
    expect(confirmed.biometricVerified).toBe(true);
  });

  it("leaves what an 'always' decision covers to the server", async () => {
    const always = await buildSignedApprovalPayload({
      approval: approval(),
      approve: true,
      scope: "always",
      platformCapabilities: platform("web", false),
    });
    expect(always.payload).toEqual({
      approve: true,
      scope: "always",
      request_hash_hex: "abcd",
    });
    const once = await buildSignedApprovalPayload({
      approval: approval(),
      approve: true,
      scope: "once",
      platformCapabilities: platform("web", false),
    });
    expect(once.biometricVerified).toBe(false);
  });

  it("normalises origins", () => {
    expect(normalizeOrigin(null)).toBeNull();
    expect(normalizeOrigin("   ")).toBeNull();
    expect(normalizeOrigin("https://Example.com/a?b=1")).toBe("https://example.com");
    expect(normalizeOrigin("workspace://Notes")).toBe("workspace://notes");
    expect(normalizeOrigin("Not A URL")).toBe("not a url");
  });

  it("knows which approvals are high risk, one at a time, or expired", () => {
    for (const risk of [" Spend ", "secret_use", "irreversible", "credential_change", "unknown"]) {
      expect(isHighRiskClass(risk)).toBe(true);
    }
    for (const risk of ["read", "external_write", "send"]) {
      expect(isHighRiskClass(risk)).toBe(false);
    }

    expect(
      isOneAtATime({ risk_class: "Irreversible", summary: "Run `local_files_delete` on a.txt" }),
    ).toBe(true);
    expect(isOneAtATime({ risk_class: "irreversible", summary: "Run `shell`" })).toBe(false);
    expect(isOneAtATime({ risk_class: "low", summary: "`local_files_write`" })).toBe(false);

    const now = Date.parse("2026-12-11T12:00:00Z");
    expect(isApprovalExpired(approval({ state: "Expired" }), now)).toBe(true);
    expect(isApprovalExpired(approval({ expires_at: "2026-12-11T11:00:00Z" }), now)).toBe(true);
    expect(isApprovalExpired(approval({ expires_at: "2026-12-11T13:00:00Z" }), now)).toBe(false);
    expect(isApprovalExpired(approval({ expires_at: "not a date" }), now)).toBe(false);
  });
});
