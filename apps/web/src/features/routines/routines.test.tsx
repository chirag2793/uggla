import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import axe from "axe-core";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { UgglaApiClient } from "../../api/client";
import type { RoutineReceiptView, RoutineRunView, RoutineView, UiSession } from "../../api/types";
import type { UgglaWsClient } from "../../api/wsClient";
import { UgglaAppProvider } from "../../state/sessionStore";
import {
  RoutinesView,
  canonicalizeJson,
  sha256Hex,
  verifyRoutineReceiptOffline,
} from "./RoutinesView";

const TEST_SESSION: UiSession = {
  authenticated: true,
  edition: "hosted",
  subject_id: "11111111-1111-1111-1111-111111111111",
  org_id: "22222222-2222-2222-2222-222222222222",
  display_name: "Alice Operator",
  roles: ["admin"],
  device_id: "dev-1",
  device_bound: true,
  csrf_token: "csrf-test-token",
  expires_at: "2026-12-08T12:00:00Z",
};

function makeRoutine(overrides: Partial<RoutineView> = {}): RoutineView {
  return {
    id: "rt-1",
    org_id: "22222222-2222-2222-2222-222222222222",
    bot_id: "bot-1",
    name: "Nightly Security Audit",
    trigger_kind: "cron",
    trigger: { cron: "0 2 * * *" },
    tz: "UTC",
    autonomy: "supervised",
    enabled: true,
    version: 1,
    created_at: "2026-12-01T00:00:00Z",
    ...overrides,
  };
}

function makeRun(overrides: Partial<RoutineRunView> = {}): RoutineRunView {
  return {
    id: "rr-1",
    routine_id: "rt-1",
    run_id: "exec-1",
    state: "completed",
    due_at: "2026-12-07T02:00:00Z",
    started_at: "2026-12-07T02:00:02Z",
    finished_at: "2026-12-07T02:01:15Z",
    attempt: 1,
    error: null,
    ...overrides,
  };
}

async function makeValidReceipt(
  overrides: Partial<RoutineReceiptView> = {},
): Promise<RoutineReceiptView> {
  const body: Record<string, unknown> = {
    steps: [
      { step: 1, tool: "repo.scan", status: "ok" },
      { step: 2, tool: "report.emit", status: "ok" },
    ],
    summary: "All checks passed",
  };
  const digest = await sha256Hex(canonicalizeJson(body));
  return {
    id: "rcpt-1",
    org_id: "22222222-2222-2222-2222-222222222222",
    run_id: "exec-1",
    entries_hash_hex: digest,
    final_hash_hex: digest,
    signature_hex: "ab".repeat(64),
    key_id: "cd".repeat(32),
    algo: "ed25519",
    verified: true,
    body: {
      ...body,
      payload_sha256: digest,
      ed25519_sig_hex: "ab".repeat(64),
      public_key_hex: "cd".repeat(32),
    },
    created_at: "2026-12-07T02:01:16Z",
    ...overrides,
  };
}

function createMockApi(overrides: Partial<UgglaApiClient> = {}): UgglaApiClient {
  return {
    listRoutines: vi.fn().mockResolvedValue([makeRoutine()]),
    toggleRoutine: vi.fn().mockResolvedValue(makeRoutine({ enabled: false })),
    triggerRoutine: vi.fn().mockResolvedValue(
      makeRun({
        id: "rr-2",
        run_id: "exec-2",
        state: "running",
        finished_at: null,
      }),
    ),
    stopRoutineRun: vi.fn().mockResolvedValue(
      makeRun({
        id: "rr-2",
        run_id: "exec-2",
        state: "stopped",
      }),
    ),
    listRoutineRuns: vi.fn().mockResolvedValue([makeRun()]),
    getRoutineReceipt: vi.fn().mockImplementation(() => makeValidReceipt()),
    getPolicyLock: vi.fn().mockResolvedValue({
      lock: {
        disable_local_pc: false,
        disable_chrome_ext: false,
        require_verified_marketplace: false,
        disable_cloud_stt: false,
      },
      settings: {
        local_pc_enabled: true,
        chrome_ext_enabled: true,
        cloud_stt_enabled: true,
      },
    }),
    ...overrides,
  } as unknown as UgglaApiClient;
}

function renderRoutinesView(api: UgglaApiClient): ReturnType<typeof render> {
  const ws = {
    getConnectionState: () => "disconnected" as const,
    onStateChange: () => () => {},
    disconnect: () => {},
  } as unknown as UgglaWsClient;

  return render(
    <UgglaAppProvider apiClient={api} wsClient={ws} initialSession={TEST_SESSION}>
      <main>
        <RoutinesView />
      </main>
    </UgglaAppProvider>,
  );
}

describe("RoutinesView (T015)", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("lists routines with trigger kind, schedule, toggle switch, trigger button, and run history", async () => {
    const cronRoutine = makeRoutine({
      id: "rt-cron",
      name: "Nightly Security Audit",
      trigger_kind: "cron",
      trigger: { cron: "0 2 * * *" },
      tz: "UTC",
      enabled: true,
    });
    const webhookRoutine = makeRoutine({
      id: "rt-hook",
      name: "PR Webhook Triage",
      trigger_kind: "webhook",
      trigger: { path: "/hooks/github" },
      autonomy: "autonomous",
      enabled: false,
    });
    const manualRoutine = makeRoutine({
      id: "rt-manual",
      name: "On-Demand Cleanup",
      trigger_kind: "manual",
      trigger: {},
      enabled: true,
    });

    const runs = [
      makeRun({
        id: "rr-active",
        routine_id: "rt-cron",
        run_id: "exec-active",
        state: "running",
        finished_at: null,
      }),
      makeRun({
        id: "rr-failed",
        routine_id: "rt-cron",
        run_id: "exec-failed",
        state: "failed",
        error: "Rate limit exceeded on upstream connector",
      }),
    ];

    const api = createMockApi({
      listRoutines: vi.fn().mockResolvedValue([cronRoutine, webhookRoutine, manualRoutine]),
      listRoutineRuns: vi.fn().mockResolvedValue(runs),
    });

    const { container } = renderRoutinesView(api);

    expect(
      await screen.findByRole("heading", { name: "Nightly Security Audit" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "PR Webhook Triage" })).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "On-Demand Cleanup" })).toBeInTheDocument();

    expect(screen.getByText("On a schedule")).toBeInTheDocument();
    expect(screen.getByText("On a web call")).toBeInTheDocument();
    expect(screen.getByText("Started by hand")).toBeInTheDocument();
    expect(screen.getByText("Every day at 02:00 (UTC)")).toBeInTheDocument();

    // Run history with explicit timestamps & trace/error
    expect(
      await screen.findByText(/Rate limit exceeded on upstream connector/),
    ).toBeInTheDocument();
    expect(screen.getAllByText(/UTC/).length).toBeGreaterThanOrEqual(1);
    expect(screen.getByRole("button", { name: /Stop active run/i })).toBeInTheDocument();

    const axeResults = await axe.run(container);
    expect(axeResults.violations).toEqual([]);
  });

  it("toggles routine enabled switch, triggers routine now, and stops an active run", async () => {
    const user = userEvent.setup();
    const routine = makeRoutine({ id: "rt-1", name: "Digest Routine", enabled: true });
    const activeRun = makeRun({
      id: "rr-running",
      routine_id: "rt-1",
      run_id: "exec-running",
      state: "running",
      finished_at: null,
    });

    const toggleRoutine = vi
      .fn()
      .mockResolvedValue(makeRoutine({ id: "rt-1", name: "Digest Routine", enabled: false }));
    const triggerRoutine = vi.fn().mockResolvedValue(
      makeRun({
        id: "rr-new",
        routine_id: "rt-1",
        run_id: "exec-new",
        state: "pending",
        finished_at: null,
      }),
    );
    const stopRoutineRun = vi.fn().mockResolvedValue(
      makeRun({
        id: "rr-running",
        routine_id: "rt-1",
        run_id: "exec-running",
        state: "stopped",
      }),
    );
    const listRoutineRuns = vi
      .fn()
      .mockResolvedValueOnce([activeRun])
      .mockResolvedValueOnce([
        makeRun({
          id: "rr-new",
          routine_id: "rt-1",
          run_id: "exec-new",
          state: "pending",
          finished_at: null,
        }),
        activeRun,
      ]);

    const api = createMockApi({
      listRoutines: vi.fn().mockResolvedValue([routine]),
      toggleRoutine,
      triggerRoutine,
      stopRoutineRun,
      listRoutineRuns,
    });

    renderRoutinesView(api);

    // Toggle switch
    const toggleSwitch = await screen.findByRole("switch", { name: /Digest Routine/i });
    expect(toggleSwitch).toHaveAttribute("aria-checked", "true");
    await user.click(toggleSwitch);
    await waitFor(() => {
      expect(toggleRoutine).toHaveBeenCalledWith("rt-1", { enabled: false });
    });

    // Trigger now
    await user.click(screen.getByRole("button", { name: /Trigger now/i }));
    await waitFor(() => {
      expect(triggerRoutine).toHaveBeenCalledWith("rt-1");
    });

    // Stop active run
    const stopButtons = await screen.findAllByRole("button", { name: /Stop active run/i });
    const firstStopButton = stopButtons[0];
    if (!firstStopButton) {
      throw new Error("Expected at least one Stop active run button");
    }
    await user.click(firstStopButton);
    await waitFor(() => {
      expect(stopRoutineRun).toHaveBeenCalledWith("rt-1", "rr-new");
    });
  });

  it("downloads receipt as JSON Blob and verifies valid and tampered receipts offline", async () => {
    const user = userEvent.setup();
    const validReceipt = await makeValidReceipt();
    const tamperedReceipt: RoutineReceiptView = {
      ...validReceipt,
      id: "rcpt-tampered",
      run_id: "exec-tampered",
      body: {
        ...validReceipt.body,
        summary: "TAMPERED PAYLOAD",
      },
    };

    const createObjectUrlSpy = vi.fn((obj: Blob | MediaSource) => {
      expect(obj).toBeInstanceOf(Blob);
      return "blob:mock-receipt-url";
    });
    const revokeObjectUrlSpy = vi.fn();
    Object.defineProperty(URL, "createObjectURL", {
      writable: true,
      configurable: true,
      value: createObjectUrlSpy,
    });
    Object.defineProperty(URL, "revokeObjectURL", {
      writable: true,
      configurable: true,
      value: revokeObjectUrlSpy,
    });
    const anchorClickSpy = vi
      .spyOn(HTMLAnchorElement.prototype, "click")
      .mockImplementation(() => {});

    const runValid = makeRun({ id: "rr-valid", run_id: "exec-1", state: "completed" });
    const runTampered = makeRun({ id: "rr-tampered", run_id: "exec-tampered", state: "completed" });

    const getRoutineReceipt = vi.fn((runId: string) => {
      if (runId === "exec-tampered") {
        return Promise.resolve(tamperedReceipt);
      }
      return Promise.resolve(validReceipt);
    });

    const api = createMockApi({
      listRoutines: vi.fn().mockResolvedValue([makeRoutine()]),
      listRoutineRuns: vi.fn().mockResolvedValue([runValid, runTampered]),
      getRoutineReceipt,
    });

    renderRoutinesView(api);

    const downloadButtons = await screen.findAllByRole("button", { name: /Download receipt/i });
    const firstDownloadButton = downloadButtons[0];
    if (!firstDownloadButton) {
      throw new Error("Expected Download receipt button");
    }
    await user.click(firstDownloadButton);

    await waitFor(() => {
      expect(getRoutineReceipt).toHaveBeenCalledWith("exec-1");
      expect(createObjectUrlSpy).toHaveBeenCalledTimes(1);
      expect(anchorClickSpy).toHaveBeenCalledTimes(1);
    });
    const firstCallArg = createObjectUrlSpy.mock.calls[0]?.[0];
    expect(firstCallArg).toBeInstanceOf(Blob);

    // Verify valid receipt
    const verifyButtons = screen.getAllByRole("button", { name: /Verify receipt/i });
    const firstVerifyButton = verifyButtons[0];
    const secondVerifyButton = verifyButtons[1];
    if (!firstVerifyButton || !secondVerifyButton) {
      throw new Error("Expected two Verify receipt buttons");
    }
    await user.click(firstVerifyButton);

    const verificationRegion = await screen.findByRole("region", { name: /Receipt verification/i });
    expect(within(verificationRegion).getByText(/^Verified$/i)).toBeInTheDocument();
    expect(
      within(verificationRegion).getByText(/Execution receipt signature verified\./i),
    ).toBeInTheDocument();
    expect(verificationRegion).toHaveTextContent(`Audit reference: ${validReceipt.final_hash_hex}`);

    // Verify tampered receipt
    await user.click(secondVerifyButton);
    await waitFor(() => {
      expect(within(verificationRegion).getByText(/^Tampered$/i)).toBeInTheDocument();
      expect(
        within(verificationRegion).getByText(/Execution receipt verification failed\./i),
      ).toBeInTheDocument();
    });
  });

  it("computes SHA-256 and verifies receipt cleanly even when crypto.subtle is unavailable", async () => {
    const validReceipt = await makeValidReceipt();
    const originalCrypto = globalThis.crypto;

    // Simulate environment without crypto.subtle
    Object.defineProperty(globalThis, "crypto", {
      writable: true,
      configurable: true,
      value: {},
    });

    try {
      const okResult = await verifyRoutineReceiptOffline(validReceipt);
      expect(okResult.status).toBe("verified");
      expect(okResult.computedSha256).toBe(validReceipt.entries_hash_hex);

      const tampered = await verifyRoutineReceiptOffline({
        ...validReceipt,
        verified: false,
      });
      expect(tampered.status).toBe("tampered");
    } finally {
      Object.defineProperty(globalThis, "crypto", {
        writable: true,
        configurable: true,
        value: originalCrypto,
      });
    }
  });

  it("deletes a routine only after it is confirmed", async () => {
    const user = userEvent.setup();
    const deleteRoutine = vi.fn().mockResolvedValue(undefined);
    renderRoutinesView(
      createMockApi({
        listRoutines: vi.fn().mockResolvedValue([makeRoutine()]),
        deleteRoutine,
      }),
    );

    await user.click(
      await screen.findByRole("button", { name: "Delete routine Nightly Security Audit" }),
    );
    const dialog = await screen.findByRole("dialog");
    expect(deleteRoutine).not.toHaveBeenCalled();
    await user.click(within(dialog).getByRole("button", { name: "Delete routine" }));

    await waitFor(() => {
      expect(screen.queryByRole("heading", { name: "Nightly Security Audit" })).toBeNull();
    });
    expect(deleteRoutine).toHaveBeenCalledWith("rt-1");
    expect(screen.getByText(/routines configured/)).toBeInTheDocument();
  });

  it("keeps a routine the server would not delete and says why", async () => {
    const user = userEvent.setup();
    renderRoutinesView(
      createMockApi({
        listRoutines: vi.fn().mockResolvedValue([makeRoutine()]),
        deleteRoutine: vi.fn().mockRejectedValue(new Error("a run has not finished")),
      }),
    );

    await user.click(
      await screen.findByRole("button", { name: "Delete routine Nightly Security Audit" }),
    );
    await user.click(
      within(await screen.findByRole("dialog")).getByRole("button", { name: "Delete routine" }),
    );

    expect(await screen.findByText("a run has not finished")).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Nightly Security Audit" })).toBeInTheDocument();
  });

  it("shows only the error and Retry when the list cannot be loaded", async () => {
    const user = userEvent.setup();
    const listRoutines = vi
      .fn()
      .mockRejectedValueOnce(new Error("routines are unavailable"))
      .mockResolvedValue([makeRoutine()]);
    renderRoutinesView(createMockApi({ listRoutines }));

    expect(await screen.findByText("routines are unavailable")).toBeInTheDocument();
    expect(screen.queryByText(/routines configured/)).toBeNull();
    await user.click(screen.getByRole("button", { name: "Retry" }));
    expect(
      await screen.findByRole("heading", { name: "Nightly Security Audit" }),
    ).toBeInTheDocument();
  });
});
