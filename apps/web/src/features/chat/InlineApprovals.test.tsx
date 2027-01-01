import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, it, vi } from "vitest";
import { createApiClient } from "../../api/client";
import type { ApprovalView, RunRecord, UiSession } from "../../api/types";
import { AppIntlProvider } from "../../i18n";
import { UgglaAppProvider } from "../../state/sessionStore";
import { usePendingApprovals } from "../approvals/usePendingApprovals";
import { InlineApprovals } from "./InlineApprovals";

const APPROVAL: ApprovalView = {
  id: "apr-1",
  run_id: "run-1",
  step_no: 1,
  request_hash_hex: "hash-1",
  tool_call_id: "call-1",
  tool_name: "computer_shell",
  summary: "Run echo hi",
  risk_class: "irreversible",
  origin: null,
  tainted: false,
  state: "pending",
  expires_at: "2999-01-01T00:00:00Z",
  created_at: "2026-01-01T00:00:00Z",
  allowed_scopes: ["once"],
} as unknown as ApprovalView;

const SESSION = { authenticated: true, roles: ["owner"] } as unknown as UiSession;

function Count(): React.ReactElement {
  return <output>{usePendingApprovals(60_000).pending.length}</output>;
}

it("lets a decided card slide away, and every count drop at once", async () => {
  const user = userEvent.setup();
  const api = createApiClient();
  let waiting = [APPROVAL];
  vi.spyOn(api, "listApprovals").mockImplementation(() => Promise.resolve(waiting));
  vi.spyOn(api, "getRun").mockResolvedValue({ session_id: "s1" } as unknown as RunRecord);
  const decide = vi.spyOn(api, "decideApproval").mockImplementation(() => {
    waiting = [];
    return Promise.resolve({ ...APPROVAL, state: "denied" });
  });
  render(
    <AppIntlProvider>
      <UgglaAppProvider apiClient={api} initialSession={SESSION} initialPolicyLock={null}>
        <InlineApprovals sessionId="s1" refreshKey="" />
        <Count />
      </UgglaAppProvider>
    </AppIntlProvider>,
  );

  const deny = await screen.findByRole("button", { name: "Deny" });
  expect(screen.getByText("1", { selector: "output" })).toBeInTheDocument();
  await user.click(deny);

  // The list no longer has it, and the card is still there to slide away.
  expect(await screen.findByText("0", { selector: "output" })).toBeInTheDocument();
  expect(screen.getByRole("article")).toHaveAttribute("data-leaving", "true");
  expect(screen.getByRole("button", { name: "Deny" })).toBeDisabled();
  await waitFor(() => {
    expect(screen.queryByRole("article")).toBeNull();
  });
  expect(decide).toHaveBeenCalledTimes(1);
});
