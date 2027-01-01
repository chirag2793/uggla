import type * as React from "react";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import axe from "axe-core";
import { afterEach, describe, expect, it, vi } from "vitest";
import { ApiError, type UgglaApiClient } from "../../api/client";
import type { ApprovalView, UiSession } from "../../api/types";
import type { UgglaWsClient } from "../../api/wsClient";
import {
  resetPlatformAdapterForTest,
  setPlatformAdapterForTest,
  type PlatformCapabilities,
} from "../../platform";
import { UgglaAppProvider, useUgglaApp } from "../../state/sessionStore";
import { APPROVALS_CHANGED_EVENT } from "../../state/approvalsChanged";
import { ApprovalsView, buildSignedApprovalPayload } from "./ApprovalsView";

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

const FUTURE_EXPIRY = "2099-12-07T18:30:00Z";
const PAST_EXPIRY = "2020-01-01T00:00:00Z";

function makeApproval(overrides: Partial<ApprovalView> = {}): ApprovalView {
  return {
    id: "apr-1",
    run_id: "run-101",
    step_no: 3,
    request_hash_hex: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    summary: "Run `curl https://api.github.com/user` with read-only scope",
    risk_class: "external_write",
    origin: "https://API.GitHub.COM:443/repos",
    tainted: false,
    state: "pending",
    decision_scope: null,
    expires_at: FUTURE_EXPIRY,
    allowed_scopes: ["once", "run", "always"],
    changes_files: false,
    ...overrides,
  };
}

function createMockApi(overrides: Partial<UgglaApiClient> = {}): UgglaApiClient {
  return {
    listApprovals: vi.fn().mockResolvedValue([makeApproval()]),
    getApproval: vi.fn().mockResolvedValue(makeApproval()),
    decideApproval: vi.fn().mockResolvedValue(
      makeApproval({
        state: "approved",
        decision_scope: "once",
      }),
    ),
    listPolicyRules: vi.fn().mockResolvedValue([]),
    deletePolicyRule: vi.fn().mockResolvedValue(undefined),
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

function NotificationProbe(): React.ReactElement {
  const { notifications } = useUgglaApp();
  return (
    <aside aria-label="In-app notifications probe">
      <ul data-testid="notifications-list">
        {notifications.map((n) => (
          <li key={n.id} data-severity={n.severity}>
            <span>{n.title}</span>
            <span>{n.detail}</span>
          </li>
        ))}
      </ul>
    </aside>
  );
}

function renderApprovalsView(api: UgglaApiClient): ReturnType<typeof render> {
  const ws = {
    getConnectionState: () => "disconnected" as const,
    onStateChange: () => () => {},
    disconnect: () => {},
  } as unknown as UgglaWsClient;

  return render(
    <UgglaAppProvider
      apiClient={api}
      wsClient={ws}
      initialSession={TEST_SESSION}
      initialPolicyLock={{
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
      }}
    >
      <main>
        <ApprovalsView />
        <NotificationProbe />
      </main>
    </UgglaAppProvider>,
  );
}

describe("ApprovalsView (T013)", () => {
  afterEach(() => {
    resetPlatformAdapterForTest();
    vi.restoreAllMocks();
  });

  it("lists pending and recent approvals with metadata, sanitized summary, normalized origin, taint badge, hash, and explicit timestamp", async () => {
    const lowPending = makeApproval({
      id: "apr-low",
      summary: "Fetch issue list <script>alert(1)</script> sk-secret12345678",
      risk_class: "external_write",
      origin: "https://API.GitHub.COM/repos/uggla",
      tainted: false,
      request_hash_hex: "1111222233334444",
    });
    const taintedPending = makeApproval({
      id: "apr-tainted",
      run_id: "run-202",
      step_no: 7,
      summary: "Forward **external email** payload",
      risk_class: "send",
      origin: "https://untrusted.example.org/hook",
      tainted: true,
      request_hash_hex: "9999888877776666",
    });

    const api = createMockApi({
      listApprovals: vi.fn().mockResolvedValue([lowPending, taintedPending]),
    });

    const { container } = renderApprovalsView(api);

    expect((await screen.findAllByText(/1111222233334444/)).length).toBeGreaterThanOrEqual(1);
    expect(screen.getAllByText(/run-101/).length).toBeGreaterThanOrEqual(1);
    expect(screen.getAllByText(/run-202/).length).toBeGreaterThanOrEqual(1);

    // Normalized origin (scheme + host lowercase)
    expect(screen.getAllByText(/https:\/\/api\.github\.com/i).length).toBeGreaterThanOrEqual(1);
    expect(screen.getByText(/https:\/\/untrusted\.example\.org/i)).toBeInTheDocument();

    // Explicit timezone timestamp (UTC default)
    expect(screen.getAllByText(/2099/).length).toBeGreaterThanOrEqual(1);
    expect(screen.getAllByText(/UTC/).length).toBeGreaterThanOrEqual(1);

    // Taint badge
    const taintBadges = screen.getAllByText(/Untrusted content/i);
    expect(taintBadges.length).toBeGreaterThanOrEqual(1);
    expect(taintBadges[0]?.closest("[data-variant='taint']")).toBeInTheDocument();

    // Script stripped and secret redacted via SafeMarkdown
    expect(container.querySelector("script")).toBeNull();
    expect(screen.queryByText(/sk-secret12345678/)).not.toBeInTheDocument();
    expect(screen.getAllByText(/\[REDACTED\]/)[0]).toBeInTheDocument();

    // In-app notifications pushed for pending approvals
    const notificationsList = screen.getByTestId("notifications-list");
    expect(within(notificationsList).getAllByRole("listitem").length).toBeGreaterThanOrEqual(2);

    const axeResults = await axe.run(container);
    expect(axeResults.violations).toEqual([]);
  });

  it("names the bot that asked, in the list and in the details (T048)", async () => {
    const api = createMockApi({
      listApprovals: vi
        .fn()
        .mockResolvedValue([
          makeApproval({ id: "apr-bot", bot_id: "bot-7", bot_name: "Research Owl", step_no: 4 }),
        ]),
    });
    renderApprovalsView(api);
    expect(await screen.findByText("Research Owl · Step 4")).toBeInTheDocument();
    expect(screen.getByText("Bot")).toBeInTheDocument();
    expect(screen.getAllByText("Research Owl").length).toBeGreaterThanOrEqual(1);
  });

  it("shows what a change to the person's own file would do, as plain text", async () => {
    const getApprovalPreview = vi.fn().mockResolvedValue({
      preview: "Changes notes.txt:\n-hello <b>old</b>\n+changed by the bot\n",
    });
    const api = createMockApi({
      listApprovals: vi.fn().mockResolvedValue([
        makeApproval({
          id: "apr-file",
          summary: "Execute tool `local_files_write` (risk=irreversible)",
          risk_class: "irreversible",
          allowed_scopes: ["once"],
          changes_files: true,
        }),
      ]),
      getApprovalPreview,
    });
    renderApprovalsView(api);
    const preview = await screen.findByTestId("change-preview");
    expect(preview.textContent).toContain("-hello <b>old</b>");
    expect(preview.textContent).toContain("+changed by the bot");
    expect(preview.querySelector("b")).toBeNull();
    expect(getApprovalPreview).toHaveBeenCalledWith("apr-file");
  });

  it("asks for no preview of an approval that is not about the person's files", async () => {
    const getApprovalPreview = vi.fn();
    const api = createMockApi({ getApprovalPreview });
    renderApprovalsView(api);
    await screen.findAllByText(/curl/);
    expect(getApprovalPreview).not.toHaveBeenCalled();
    expect(screen.queryByTestId("change-preview")).toBeNull();
  });

  it("supports Approve Once, Approve This Run, and Deny actions and pushes notifications", async () => {
    const user = userEvent.setup();
    const pending = makeApproval({ id: "apr-1", request_hash_hex: "hash-abc-123" });
    const decideApproval = vi
      .fn()
      .mockResolvedValueOnce(
        makeApproval({ id: "apr-1", state: "approved", decision_scope: "once" }),
      )
      .mockResolvedValueOnce(
        makeApproval({ id: "apr-1", state: "approved", decision_scope: "run" }),
      )
      .mockResolvedValueOnce(
        makeApproval({ id: "apr-1", state: "denied", decision_scope: "once" }),
      );

    const listApprovals = vi.fn().mockResolvedValue([pending]);
    const api = createMockApi({ listApprovals, decideApproval });

    const firstRender = renderApprovalsView(api);
    await screen.findByRole("button", { name: /Approve once/i });

    await user.click(screen.getByRole("button", { name: /Approve once/i }));
    await waitFor(() => {
      expect(decideApproval).toHaveBeenCalledWith("apr-1", {
        approve: true,
        scope: "once",
        request_hash_hex: "hash-abc-123",
      });
    });

    firstRender.unmount();

    // Re-render fresh pending items for run and deny checks
    const pendingRun = makeApproval({ id: "apr-2", request_hash_hex: "hash-run-456" });
    const pendingDeny = makeApproval({ id: "apr-3", request_hash_hex: "hash-deny-789" });
    const decide2 = vi
      .fn()
      .mockResolvedValue(makeApproval({ id: "apr-2", state: "approved", decision_scope: "run" }));
    const api2 = createMockApi({
      listApprovals: vi.fn().mockResolvedValue([pendingRun, pendingDeny]),
      decideApproval: decide2,
    });

    renderApprovalsView(api2);
    await user.click(await screen.findByRole("button", { name: /Approve for this run/i }));
    await waitFor(() => {
      expect(decide2).toHaveBeenCalledWith("apr-2", {
        approve: true,
        scope: "run",
        request_hash_hex: "hash-run-456",
      });
    });

    // Select apr-3 and deny
    const itemBtn = screen.getByRole("button", { name: /hash-deny-789/i });
    await user.click(itemBtn);
    await user.click(screen.getByRole("button", { name: /^Deny$/i }));
    await waitFor(() => {
      expect(decide2).toHaveBeenCalledWith("apr-3", {
        approve: false,
        scope: "once",
        request_hash_hex: "hash-deny-789",
      });
    });
  });

  it("takes a decided request out of the list, and leaves the next one undecided", async () => {
    const user = userEvent.setup();
    const first = makeApproval({ id: "apr-1", request_hash_hex: "hash-first" });
    const second = makeApproval({ id: "apr-2", request_hash_hex: "hash-second" });
    const decideApproval = vi.fn().mockResolvedValue({ ...first, state: "denied" });
    const changed = vi.fn();
    window.addEventListener(APPROVALS_CHANGED_EVENT, changed);
    renderApprovalsView(
      createMockApi({ listApprovals: vi.fn().mockResolvedValue([first, second]), decideApproval }),
    );

    await screen.findByRole("button", { name: /hash-first/ });
    await user.dblClick(screen.getByRole("button", { name: "Deny" }));
    await waitFor(() => {
      expect(screen.queryByRole("button", { name: /hash-first/ })).toBeNull();
    });
    expect(document.querySelector(".approval-leaving")).not.toBeNull();
    await waitFor(() => {
      expect(document.querySelector(".approval-leaving")).toBeNull();
    });
    expect(screen.getByRole("button", { name: /hash-second/ })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Deny" })).toBeDisabled();
    expect(decideApproval).toHaveBeenCalledTimes(1);
    expect(changed).toHaveBeenCalledTimes(1);
    window.removeEventListener(APPROVALS_CHANGED_EVENT, changed);
  });

  it("requires ConfirmDialog for Approve Always and closes on Escape without submitting", async () => {
    const user = userEvent.setup();
    const lowUntainted = makeApproval({
      id: "apr-safe",
      risk_class: "external_write",
      tainted: false,
      origin: "https://api.github.com/issues",
      request_hash_hex: "safe-hash-001",
    });

    const decideApproval = vi.fn().mockResolvedValue(
      makeApproval({
        id: "apr-safe",
        state: "approved",
        decision_scope: "always",
      }),
    );

    const api = createMockApi({
      listApprovals: vi.fn().mockResolvedValue([lowUntainted]),
      decideApproval,
    });

    renderApprovalsView(api);

    const alwaysBtn = await screen.findByRole("button", { name: /Always approve/i });
    expect(alwaysBtn).toBeEnabled();
    await user.click(alwaysBtn);

    const dialog = await screen.findByRole("dialog");
    expect(dialog).toBeVisible();
    expect(within(dialog).getByText(/persistent policy rule/i)).toBeInTheDocument();

    // Escape closes dialog without calling decideApproval
    await user.keyboard("{Escape}");
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    });
    expect(decideApproval).not.toHaveBeenCalled();

    // Re-open and confirm
    await user.click(screen.getByRole("button", { name: /Always approve/i }));
    const reopenedDialog = await screen.findByRole("dialog");
    await user.click(
      within(reopenedDialog).getByRole("button", { name: /Confirm always approve/i }),
    );

    await waitFor(() => {
      expect(decideApproval).toHaveBeenCalledWith("apr-safe", {
        approve: true,
        scope: "always",
        request_hash_hex: "safe-hash-001",
      });
    });
  });

  it("lists the standing rules and removes one", async () => {
    const user = userEvent.setup();
    const deletePolicyRule = vi.fn().mockResolvedValue(undefined);
    const api = createMockApi({
      listPolicyRules: vi.fn().mockResolvedValue([
        {
          id: "rule-1",
          bot_id: "bot-1",
          bot_name: "Ada",
          tool_glob: "github__create_issue",
          risk_class: "external_write",
          origin_matcher: "https://api.github.com",
          effect: "allow",
          scope: "always",
          taint_safe: false,
          version: 1,
          expires_at: FUTURE_EXPIRY,
        },
      ]),
      deletePolicyRule,
    });
    renderApprovalsView(api);

    expect(await screen.findByText("github__create_issue")).toBeInTheDocument();
    expect(
      screen.getByText(/Ada · external_write · https:\/\/api\.github\.com/),
    ).toBeInTheDocument();
    await user.click(
      screen.getByRole("button", { name: "Remove the rule for github__create_issue" }),
    );
    await waitFor(() => {
      expect(screen.queryByText("github__create_issue")).not.toBeInTheDocument();
    });
    expect(deletePolicyRule).toHaveBeenCalledWith("rule-1");
  });

  it("disables Approve Always when the server refuses it", async () => {
    const api = createMockApi({
      listApprovals: vi.fn().mockResolvedValue([makeApproval({ allowed_scopes: ["once", "run"] })]),
    });
    renderApprovalsView(api);
    expect(await screen.findByRole("button", { name: /Always approve/i })).toBeDisabled();
  });

  it("disables Approve Always and warns when request is tainted or high-risk", async () => {
    const user = userEvent.setup();
    const taintedReq = makeApproval({
      id: "apr-tainted-1",
      tainted: true,
      risk_class: "external_write",
      request_hash_hex: "taint-hash-1",
    });
    const highRiskReq = makeApproval({
      id: "apr-high-1",
      tainted: false,
      risk_class: "spend",
      request_hash_hex: "high-hash-1",
    });

    const api = createMockApi({
      listApprovals: vi.fn().mockResolvedValue([taintedReq, highRiskReq]),
    });

    renderApprovalsView(api);

    const alwaysBtnTainted = await screen.findByRole("button", { name: /Always approve/i });
    expect(alwaysBtnTainted).toBeDisabled();
    expect(screen.getByText(/untrusted or external content/i)).toBeInTheDocument();

    // Switch to high-risk request
    await user.click(screen.getByRole("button", { name: /high-hash-1/i }));
    const alwaysBtnHigh = screen.getByRole("button", { name: /Always approve/i });
    expect(alwaysBtnHigh).toBeDisabled();
    expect(screen.getByText(/be allowed for good/i)).toBeInTheDocument();
  });

  it("disables all decision buttons for non-pending and past-expiry approvals", async () => {
    const user = userEvent.setup();
    const expiredPending = makeApproval({
      id: "apr-expired",
      state: "pending",
      expires_at: PAST_EXPIRY,
      request_hash_hex: "expired-hash-1",
    });
    const alreadyDecided = makeApproval({
      id: "apr-decided",
      state: "approved",
      decision_scope: "once",
      expires_at: FUTURE_EXPIRY,
      request_hash_hex: "decided-hash-2",
    });

    const api = createMockApi({
      listApprovals: vi.fn().mockResolvedValue([expiredPending, alreadyDecided]),
    });

    renderApprovalsView(api);

    await screen.findByText(/This approval request has expired\./i);
    expect(screen.getAllByText(/^expired$/i).length).toBeGreaterThanOrEqual(1);
    expect(screen.getByRole("button", { name: /Approve once/i })).toBeDisabled();
    expect(screen.getByRole("button", { name: /Approve for this run/i })).toBeDisabled();
    expect(screen.getByRole("button", { name: /Always approve/i })).toBeDisabled();
    expect(screen.getByRole("button", { name: /^Deny$/i })).toBeDisabled();

    // Select non-pending decided approval
    await user.click(screen.getByRole("button", { name: /decided-hash-2/i }));
    expect(screen.getByRole("button", { name: /Approve once/i })).toBeDisabled();
    expect(screen.getByRole("button", { name: /^Deny$/i })).toBeDisabled();
  });

  it("handles 409 Conflict by refreshing list and showing resolved-elsewhere banner with audit ref", async () => {
    const user = userEvent.setup();
    const initial = makeApproval({
      id: "apr-race",
      state: "pending",
      request_hash_hex: "race-hash-999",
    });
    const resolved = makeApproval({
      id: "apr-race",
      state: "approved",
      decision_scope: "once",
      request_hash_hex: "race-hash-999",
    });

    const listApprovals = vi
      .fn()
      .mockResolvedValueOnce([initial])
      .mockResolvedValueOnce([resolved]);
    const decideApproval = vi
      .fn()
      .mockRejectedValueOnce(new ApiError(409, "approval already decided", "CONFLICT"));

    const api = createMockApi({ listApprovals, decideApproval });
    renderApprovalsView(api);

    await user.click(await screen.findByRole("button", { name: /Approve once/i }));

    await waitFor(() => {
      expect(listApprovals).toHaveBeenCalledTimes(2);
    });

    expect(screen.getByText(/resolved elsewhere/i)).toBeInTheDocument();
    expect(screen.getByText(/Audit reference: race-hash-999/i)).toBeInTheDocument();
  });

  it("calls requestBiometricConfirm on embedded platforms and aborts when declined", async () => {
    const user = userEvent.setup();
    const requestBiometricConfirm = vi
      .fn()
      .mockResolvedValueOnce({ confirmed: false, method: "biometric", reason: "User cancelled" })
      .mockResolvedValueOnce({ confirmed: true, method: "biometric" });

    const embeddedPlatform: PlatformCapabilities = {
      kind: "tauri-desktop",
      onVoiceTranscript: () => () => {},
      requestBiometricConfirm,
      registerPushNotifications: () => Promise.resolve({ supported: false, granted: false }),
      registerHotkeys: () =>
        Promise.resolve({ supported: false, registeredIds: [], unsubscribe: () => {} }),
    };
    setPlatformAdapterForTest(embeddedPlatform);

    // Direct hook unit check
    const approval = makeApproval({ id: "apr-bio", request_hash_hex: "bio-hash-111" });
    const declinedResult = await buildSignedApprovalPayload({
      approval,
      approve: true,
      scope: "once",
    });
    expect(declinedResult.ok).toBe(false);
    expect(declinedResult.biometricVerified).toBe(false);
    expect(requestBiometricConfirm).toHaveBeenCalledTimes(1);

    // UI flow when biometric succeeds
    const decideApproval = vi
      .fn()
      .mockResolvedValue(
        makeApproval({ id: "apr-bio", state: "approved", decision_scope: "once" }),
      );
    const api = createMockApi({
      listApprovals: vi.fn().mockResolvedValue([approval]),
      decideApproval,
    });

    renderApprovalsView(api);
    await user.click(await screen.findByRole("button", { name: /Approve once/i }));

    await waitFor(() => {
      expect(requestBiometricConfirm).toHaveBeenCalledTimes(2);
      expect(decideApproval).toHaveBeenCalledWith("apr-bio", {
        approve: true,
        scope: "once",
        request_hash_hex: "bio-hash-111",
      });
    });
  });

  it("supports keyboard navigation with Tab, Arrow keys, Enter, and Space", async () => {
    const user = userEvent.setup();
    const first = makeApproval({ id: "apr-k1", request_hash_hex: "key-hash-1" });
    const second = makeApproval({ id: "apr-k2", request_hash_hex: "key-hash-2" });
    const api = createMockApi({
      listApprovals: vi.fn().mockResolvedValue([first, second]),
    });

    renderApprovalsView(api);

    const firstItem = await screen.findByRole("button", { name: /key-hash-1/i });
    const secondItem = screen.getByRole("button", { name: /key-hash-2/i });

    firstItem.focus();
    expect(firstItem).toHaveFocus();

    await user.keyboard("{ArrowDown}");
    expect(secondItem).toHaveFocus();
    await user.keyboard("{Enter}");
    expect(secondItem).toHaveAttribute("aria-pressed", "true");

    await user.keyboard("{ArrowUp}");
    expect(firstItem).toHaveFocus();
    await user.keyboard(" ");
    expect(firstItem).toHaveAttribute("aria-pressed", "true");
  });

  it("does not call the list empty before it has been loaded", async () => {
    let answer: (items: ApprovalView[]) => void = () => {};
    renderApprovalsView(
      createMockApi({
        listApprovals: vi.fn().mockReturnValue(
          new Promise<ApprovalView[]>((resolve) => {
            answer = resolve;
          }),
        ),
      }),
    );

    expect(screen.getByRole("status")).toHaveTextContent("Loading...");
    expect(screen.queryByText(/No pending approval/)).toBeNull();
    answer([]);
    expect(await screen.findByText("No pending approvals")).toBeInTheDocument();
    expect(screen.getByText("No pending approval requests.")).toBeInTheDocument();
  });
});
