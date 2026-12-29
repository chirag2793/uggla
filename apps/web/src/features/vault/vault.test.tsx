import { QueryClient } from "@tanstack/react-query";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import axe from "axe-core";
import { beforeAll, describe, expect, it, vi } from "vitest";
import { UgglaApiClient } from "../../api/client";
import type {
  ApprovalView,
  BotRecord,
  PolicyLockState,
  SecretGrantRecord,
  SecretMetadataRecord,
  UiSession,
} from "../../api/types";
import { UgglaAppProvider } from "../../state/sessionStore";
import { VaultView } from "./VaultView";

beforeAll(() => {
  if (typeof HTMLElement.prototype.scrollIntoView !== "function") {
    HTMLElement.prototype.scrollIntoView = vi.fn();
  }
  if (typeof HTMLElement.prototype.hasPointerCapture !== "function") {
    HTMLElement.prototype.hasPointerCapture = () => false;
  }
  if (typeof HTMLElement.prototype.releasePointerCapture !== "function") {
    HTMLElement.prototype.releasePointerCapture = vi.fn();
  }
});

const TEST_SESSION: UiSession = {
  authenticated: true,
  edition: "hosted",
  subject_id: "11111111-1111-1111-1111-111111111111",
  org_id: "22222222-2222-2222-2222-222222222222",
  display_name: "Ada Lovelace",
  roles: ["admin"],
  device_id: "dev-1",
  device_bound: true,
  csrf_token: "csrf-test-token",
  expires_at: "2026-12-08T00:00:00Z",
};

const TEST_POLICY_LOCK: PolicyLockState = {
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
};

const SAMPLE_SECRETS: SecretMetadataRecord[] = [
  {
    id: "sec-1111-1111-1111-111111111111",
    org_id: "22222222-2222-2222-2222-222222222222",
    handle: "vault:prod-github-pat",
    kind: "api_token",
    key_id: "kek-9999-8888-7777-666666666666",
    origin_pattern: "https://api.github.com/*",
    created_at: "2026-12-07T08:30:00Z",
  },
];

const SAMPLE_BOTS: BotRecord[] = [
  {
    id: "bot-1111-1111-1111-111111111111",
    org_id: "22222222-2222-2222-2222-222222222222",
    name: "ReleaseBot",
    owner_subject: "11111111-1111-1111-1111-111111111111",
    config: {},
    state: "active",
    created_at: "2026-12-01T00:00:00Z",
    updated_at: "2026-12-01T00:00:00Z",
  },
];

const SAMPLE_APPROVALS: ApprovalView[] = [
  {
    id: "app-secret-1",
    run_id: "run-secret-1",
    step_no: 4,
    request_hash_hex: "deadbeef",
    summary: "Fill secret handle vault:prod-github-pat into https://api.github.com/user",
    risk_class: "secret_use",
    origin: "https://api.github.com",
    tainted: false,
    state: "pending",
    decision_scope: null,
    expires_at: "2026-12-07T12:00:00Z",
    allowed_scopes: ["once", "run", "always"],
    changes_files: false,
  },
  {
    id: "app-shell-2",
    run_id: "run-shell-2",
    step_no: 2,
    request_hash_hex: "cafebabe",
    summary: "Execute shell command ls -la",
    risk_class: "shell_exec",
    origin: null,
    tainted: false,
    state: "pending",
    decision_scope: null,
    expires_at: "2026-12-07T12:00:00Z",
    allowed_scopes: ["once", "run", "always"],
    changes_files: false,
  },
];

function renderVaultView(apiClient: UgglaApiClient): ReturnType<typeof render> {
  const queryClient = new QueryClient({
    defaultOptions: {
      queries: { retry: false },
    },
  });

  return render(
    <UgglaAppProvider
      apiClient={apiClient}
      initialSession={TEST_SESSION}
      initialPolicyLock={TEST_POLICY_LOCK}
      queryClient={queryClient}
    >
      <VaultView />
    </UgglaAppProvider>,
  );
}

describe("VaultView", () => {
  it("lists only secret handle metadata without any secret value or reveal flow, and links pending secret_use approvals", async () => {
    const api = new UgglaApiClient({ csrfToken: "csrf-test" });
    vi.spyOn(api, "listSecrets").mockResolvedValue(SAMPLE_SECRETS);
    vi.spyOn(api, "listBots").mockResolvedValue(SAMPLE_BOTS);
    vi.spyOn(api, "listApprovals").mockResolvedValue(SAMPLE_APPROVALS);

    const { container } = renderVaultView(api);

    expect(await screen.findByText("vault:prod-github-pat")).toBeInTheDocument();
    expect(screen.getByText("api_token")).toBeInTheDocument();
    expect(screen.getByText(/https:\/\/api\.github\.com\/\*/)).toBeInTheDocument();
    expect(screen.getByText(/kek-9999-8888-7777-666666666666/)).toBeInTheDocument();
    expect(screen.getByText(/08:30:00/)).toBeInTheDocument();

    // Zero reveal controls
    expect(screen.queryByRole("button", { name: /reveal|show secret|decrypt/i })).toBeNull();

    // Pending secret_use approval banner shown (and shell_exec excluded)
    expect(screen.getByText(/Fill secret handle vault:prod-github-pat/i)).toBeInTheDocument();
    expect(screen.queryByText(/Execute shell command/i)).not.toBeInTheDocument();
    expect(screen.getByRole("link", { name: /Review fill approvals/i })).toHaveAttribute(
      "href",
      "/approvals",
    );

    const axeResults = await axe.run(container);
    expect(axeResults.violations).toEqual([]);
  });

  it("submits write-only secret via type=password input and clears the value immediately", async () => {
    const api = new UgglaApiClient({ csrfToken: "csrf-test" });
    const currentSecrets = [...SAMPLE_SECRETS];
    vi.spyOn(api, "listSecrets").mockImplementation(() => Promise.resolve(currentSecrets));
    vi.spyOn(api, "listBots").mockResolvedValue(SAMPLE_BOTS);
    vi.spyOn(api, "listApprovals").mockResolvedValue([]);

    const putSpy = vi.spyOn(api, "putSecret").mockImplementation((req) => {
      const created: SecretMetadataRecord = {
        id: "sec-2222-2222-2222-222222222222",
        org_id: "22222222-2222-2222-2222-222222222222",
        handle: req.handle,
        kind: req.kind ?? "bearer_token",
        key_id: "kek-1234",
        origin_pattern: req.origin_pattern,
        created_at: "2026-12-07T10:30:00Z",
      };
      currentSecrets.push(created);
      return Promise.resolve(created);
    });

    const user = userEvent.setup();
    renderVaultView(api);

    await screen.findByText("vault:prod-github-pat");

    const handleInput = screen.getByRole("textbox", { name: /^Secret handle/i });
    const kindInput = screen.getByRole("textbox", { name: /^Secret kind/i });
    const originInput = screen.getByRole("textbox", { name: /^Allowed origin pattern/i });
    const valueInput = screen.getByLabelText(/^Secret value \(write-only\)/i);

    expect(valueInput).toHaveAttribute("type", "password");

    await user.type(handleInput, "vault:stripe-live");
    await user.clear(kindInput);
    await user.type(kindInput, "api_key");
    await user.type(originInput, "https://api.stripe.com/*");
    await user.type(valueInput, "sk_live_never_persist_in_dom");

    await user.click(screen.getByRole("button", { name: /Store secret/i }));

    // Value clears immediately and does not stay in DOM
    expect(valueInput).toHaveValue("");
    expect(document.body.innerHTML).not.toContain("sk_live_never_persist_in_dom");

    await waitFor(() => {
      expect(putSpy).toHaveBeenCalledWith({
        handle: "vault:stripe-live",
        kind: "api_key",
        origin_pattern: "https://api.stripe.com/*",
        value: "sk_live_never_persist_in_dom",
      });
    });

    expect(await screen.findByText("vault:stripe-live")).toBeInTheDocument();
    expect(document.body.innerHTML).not.toContain("sk_live_never_persist_in_dom");
  });

  it("grants secret access and revokes via ConfirmDialog with an audit confirmation banner", async () => {
    const api = new UgglaApiClient({ csrfToken: "csrf-test" });
    vi.spyOn(api, "listSecrets").mockResolvedValue(SAMPLE_SECRETS);
    vi.spyOn(api, "listBots").mockResolvedValue(SAMPLE_BOTS);
    vi.spyOn(api, "listApprovals").mockResolvedValue([]);

    const grantRecord: SecretGrantRecord = {
      id: "grant-sec-1",
      org_id: "22222222-2222-2222-2222-222222222222",
      secret_id: "sec-1111-1111-1111-111111111111",
      bot_id: "bot-1111-1111-1111-111111111111",
      granted_by: "11111111-1111-1111-1111-111111111111",
      revoked_at: null,
      created_at: "2026-12-07T10:35:00Z",
      any_field: true,
    };

    const grantSpy = vi.spyOn(api, "grantSecret").mockResolvedValue(grantRecord);
    const revokeSpy = vi.spyOn(api, "revokeSecretGrant").mockResolvedValue(undefined);

    const user = userEvent.setup();
    renderVaultView(api);

    await screen.findByText("vault:prod-github-pat");

    await user.click(screen.getByRole("combobox", { name: /Target bot/i }));
    await user.click(screen.getByRole("option", { name: "ReleaseBot" }));

    const anyField = screen.getByRole("switch", { name: /fields that show what is typed/i });
    expect(anyField).not.toBeChecked();
    await user.click(anyField);
    await user.click(screen.getByRole("button", { name: /Grant access/i }));

    await waitFor(() => {
      expect(grantSpy).toHaveBeenCalledWith("sec-1111-1111-1111-111111111111", {
        bot_id: "bot-1111-1111-1111-111111111111",
        any_field: true,
      });
    });

    expect((await screen.findAllByText(/grant-sec-1/)).length).toBeGreaterThanOrEqual(1);

    // Revoke requires ConfirmDialog
    await user.click(screen.getByRole("button", { name: /Revoke access/i }));
    expect(revokeSpy).not.toHaveBeenCalled();

    const dialog = await screen.findByRole("dialog");
    await user.click(within(dialog).getByRole("button", { name: /Confirm/i }));

    await waitFor(() => {
      expect(revokeSpy).toHaveBeenCalledWith("sec-1111-1111-1111-111111111111", "grant-sec-1");
    });

    // Audit confirmation banner appears
    expect(await screen.findByText(/Secret grant revoked and audited/i)).toBeInTheDocument();
  });

  it('shows the error and not "no secret handles" when the list cannot be loaded', async () => {
    const api = new UgglaApiClient({ csrfToken: "csrf-test" });
    vi.spyOn(api, "listSecrets").mockRejectedValue(new Error("Vault is unreachable"));
    vi.spyOn(api, "listBots").mockResolvedValue(SAMPLE_BOTS);
    vi.spyOn(api, "listApprovals").mockResolvedValue([]);

    renderVaultView(api);

    expect(await screen.findByRole("alert")).toHaveTextContent("Vault is unreachable");
    expect(screen.queryByText(/No secret handles/i)).toBeNull();
  });
});
