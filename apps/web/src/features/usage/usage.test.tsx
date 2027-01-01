import { readFileSync } from "node:fs";
import { QueryClient } from "@tanstack/react-query";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import axe from "axe-core";
import { beforeAll, describe, expect, it, vi } from "vitest";
import { UgglaApiClient } from "../../api/client";
import type {
  LabelledBudgetView,
  PolicyLockState,
  StoredFallbackChain,
  UiSession,
  UsageLimitsView,
  UsageRecord,
} from "../../api/types";
import { UgglaAppProvider } from "../../state/sessionStore";
import { aggregateUsage, formatReported, UsageView } from "./UsageView";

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

function makeSampleUsageLimits(): UsageLimitsView {
  return {
    budgets: [
      {
        id: "b1111111-1111-1111-1111-111111111111",
        org_id: "22222222-2222-2222-2222-222222222222",
        scope: "org",
        scope_id: null,
        period: "monthly",
        cap_micro_eur: 25_000_000,
        cap_figure_kind: "computed",
        spent_micro_eur: 4_500_000,
        spent_figure_kind: "provider_reported",
        reserved_micro_eur: 500_000,
        remaining_micro_eur: 20_000_000,
        on_cap: "ask",
      },
      {
        id: "b2222222-2222-2222-2222-222222222222",
        org_id: "22222222-2222-2222-2222-222222222222",
        scope: "bot",
        scope_id: "bot-alpha-01",
        period: "daily",
        cap_micro_eur: 2_000_000,
        cap_figure_kind: "computed",
        spent_micro_eur: 750_000,
        spent_figure_kind: "estimated",
        reserved_micro_eur: 100_000,
        remaining_micro_eur: 1_150_000,
        on_cap: "stop",
      },
    ],
    usage_summary: {
      total_records: 2,
      total_cost_micro_eur: 5_250_000,
      cost_figure_kind: "computed",
    },
    fallback_chain: {
      user_approved: true,
      chain: [
        { provider: "anthropic", model: "claude-sonnet-4" },
        { provider: "openai", model: "gpt-4o" },
      ],
    },
  };
}

function makeSampleUsageRecords(): UsageRecord[] {
  return [
    {
      id: "u1111111-1111-1111-1111-111111111111",
      org_id: "22222222-2222-2222-2222-222222222222",
      run_id: "r1111111-1111-1111-1111-111111111111",
      provider: "anthropic",
      model: "claude-sonnet-4",
      input_tokens: 1200,
      output_tokens: 450,
      figure_kind: "provider_reported",
      cached_tokens: null,
      cost_micro_eur: 4_500_000,
      reported_cost_micro: null,
      reported_currency: null,
      price_table_version: "2026-12-01",
      created_at: "2026-12-07T09:15:00Z",
    },
    {
      id: "u2222222-2222-2222-2222-222222222222",
      org_id: "22222222-2222-2222-2222-222222222222",
      run_id: "r2222222-2222-2222-2222-222222222222",
      provider: "openai",
      model: "gpt-4o",
      input_tokens: 800,
      output_tokens: 300,
      figure_kind: "estimated",
      cached_tokens: null,
      cost_micro_eur: 750_000,
      reported_cost_micro: null,
      reported_currency: null,
      price_table_version: null,
      created_at: "2026-12-07T10:00:00Z",
    },
  ];
}

function renderUsageView(apiClient: UgglaApiClient): ReturnType<typeof render> {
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
      <UsageView />
    </UgglaAppProvider>,
  );
}

describe("UsageView", () => {
  it("renders usage records, budgets in EUR, provenance badges on every figure, and zero subscription quotas", async () => {
    const api = new UgglaApiClient({ csrfToken: "csrf-test" });
    vi.spyOn(api, "getUsageLimits").mockResolvedValue(makeSampleUsageLimits());
    vi.spyOn(api, "listUsage").mockResolvedValue(makeSampleUsageRecords());

    const { container } = renderUsageView(api);

    expect(await screen.findByText("€5.25")).toBeInTheDocument();
    expect(screen.getByText("€25.00")).toBeInTheDocument();
    expect(screen.getAllByText("€4.50").length).toBeGreaterThanOrEqual(2);
    expect(screen.getByText("€0.50")).toBeInTheDocument();
    expect(screen.getByText("€20.00")).toBeInTheDocument();

    // Every provenance kind is explicitly badged
    expect(screen.getAllByText("Reported by provider").length).toBeGreaterThanOrEqual(2);
    expect(screen.getAllByText("Calculated").length).toBeGreaterThanOrEqual(3);
    expect(screen.getAllByText("Estimated").length).toBeGreaterThanOrEqual(2);

    // Every remaining figure container (summary and budgets) keeps its provenance badge
    const figureCells = screen.getAllByTestId("provenance-figure");
    expect(figureCells.length).toBeGreaterThanOrEqual(5);
    for (const cell of figureCells) {
      expect(
        within(cell).getByText(/^(Reported by provider|Calculated|Estimated)$/),
      ).toBeInTheDocument();
    }

    // Budget on_cap modes displayed
    expect(screen.getAllByText("Ask me").length).toBeGreaterThanOrEqual(1);
    expect(screen.getAllByText("Stop").length).toBeGreaterThanOrEqual(1);

    // Explicit timestamps are in the collapsed request list
    await userEvent.click(screen.getByText(/recent requests/i));
    expect(screen.getByText(/09:15:00/)).toBeVisible();
    expect(screen.getAllByText(/UTC/).length).toBe(2);

    // Never renders subscription plan quotas (US6)
    const bodyText = document.body.textContent;
    expect(bodyText).not.toMatch(/subscription\s+plan/i);
    expect(bodyText).not.toMatch(/plan\s+quota/i);
    expect(bodyText).not.toMatch(/seat\s+limit/i);

    const axeResults = await axe.run(container);
    expect(axeResults.violations).toEqual([]);
  });

  it("creates and updates a budget via api.upsertBudget", async () => {
    const api = new UgglaApiClient({ csrfToken: "csrf-test" });
    let currentLimits = makeSampleUsageLimits();
    vi.spyOn(api, "getUsageLimits").mockImplementation(() => Promise.resolve(currentLimits));
    vi.spyOn(api, "listUsage").mockResolvedValue(makeSampleUsageRecords());

    const upserted: LabelledBudgetView = {
      id: "b3333333-3333-3333-3333-333333333333",
      org_id: "22222222-2222-2222-2222-222222222222",
      scope: "org",
      scope_id: null,
      period: "daily",
      cap_micro_eur: 10_000_000,
      cap_figure_kind: "computed",
      spent_micro_eur: 0,
      spent_figure_kind: "computed",
      reserved_micro_eur: 0,
      remaining_micro_eur: 10_000_000,
      on_cap: "degrade",
    };

    const upsertSpy = vi.spyOn(api, "upsertBudget").mockImplementation(() => {
      currentLimits = {
        ...currentLimits,
        budgets: [...currentLimits.budgets, upserted],
      };
      return Promise.resolve(upserted);
    });

    const user = userEvent.setup();
    renderUsageView(api);

    await screen.findByText("€25.00");

    const capInput = screen.getByLabelText(/Budget cap \(EUR\)/i);
    await user.clear(capInput);
    await user.type(capInput, "10");

    await user.click(screen.getByRole("combobox", { name: /Period/i }));
    await user.click(screen.getByRole("option", { name: "Per day" }));

    await user.click(screen.getByRole("combobox", { name: /On cap/i }));
    await user.click(screen.getByRole("option", { name: "Use a cheaper model" }));

    await user.click(screen.getByRole("button", { name: /Save budget/i }));

    await waitFor(() => {
      expect(upsertSpy).toHaveBeenCalledWith({
        id: null,
        scope: "org",
        scope_id: null,
        period: "daily",
        cap_micro_eur: 10_000_000,
        on_cap: "degrade",
      });
    });

    expect((await screen.findAllByText("€10.00")).length).toBeGreaterThanOrEqual(1);
  });

  it("reorders, adds, and removes fallback chain entries and requires user_approved + ConfirmDialog before saving", async () => {
    const api = new UgglaApiClient({ csrfToken: "csrf-test" });
    const limits = makeSampleUsageLimits();
    limits.fallback_chain.user_approved = false;

    vi.spyOn(api, "getUsageLimits").mockResolvedValue(limits);
    vi.spyOn(api, "listUsage").mockResolvedValue([]);

    const setFallbackSpy = vi
      .spyOn(api, "setUsageFallback")
      .mockImplementation((chain: StoredFallbackChain) => Promise.resolve(chain));

    const user = userEvent.setup();
    renderUsageView(api);

    await screen.findByText("claude-sonnet-4");

    // Reorder: move second item (gpt-4o) up
    const moveUpButtons = screen.getAllByRole("button", { name: /Move up/i });
    expect(moveUpButtons[0]).toBeDisabled();
    const secondMoveUp = moveUpButtons[1];
    if (!secondMoveUp) {
      throw new Error("Expected second Move up button");
    }
    await user.click(secondMoveUp);

    // Add a new fallback entry
    const newModelInput = screen.getByLabelText(/Fallback model/i);
    await user.type(newModelInput, "gemini-2.5-pro");
    await user.click(screen.getByRole("combobox", { name: /Fallback provider/i }));
    await user.click(screen.getByRole("option", { name: "gemini" }));
    await user.click(screen.getByRole("button", { name: /Add fallback/i }));

    expect(screen.getByText("gemini-2.5-pro")).toBeInTheDocument();

    // Remove the last entry (claude-sonnet-4 which moved to index 1)
    const removeButtons = screen.getAllByRole("button", { name: /Remove fallback/i });
    const secondRemove = removeButtons[1];
    if (!secondRemove) {
      throw new Error("Expected second Remove fallback button");
    }
    await user.click(secondRemove);
    expect(screen.queryByText("claude-sonnet-4")).not.toBeInTheDocument();

    // Save button disabled until user_approved switch is toggled on
    const saveFallbackBtn = screen.getByRole("button", { name: /Save fallback chain/i });
    expect(saveFallbackBtn).toBeDisabled();

    const approveSwitch = screen.getByRole("switch", {
      name: /Approve model fallback chain/i,
    });
    await user.click(approveSwitch);
    expect(saveFallbackBtn).toBeEnabled();

    // Clicking save opens ConfirmDialog instead of calling API directly
    await user.click(saveFallbackBtn);
    expect(setFallbackSpy).not.toHaveBeenCalled();

    const dialog = await screen.findByRole("dialog");
    expect(dialog).toBeVisible();

    await user.click(within(dialog).getByRole("button", { name: /Confirm/i }));

    await waitFor(() => {
      expect(setFallbackSpy).toHaveBeenCalledWith({
        user_approved: true,
        chain: [
          { provider: "openai", model: "gpt-4o" },
          { provider: "gemini", model: "gemini-2.5-pro" },
        ],
        cheapest_first: false,
      });
    });
  });

  it("moves a fallback row instead of remounting it", async () => {
    const api = new UgglaApiClient({ csrfToken: "csrf-test" });
    vi.spyOn(api, "getUsageLimits").mockResolvedValue(makeSampleUsageLimits());
    vi.spyOn(api, "listUsage").mockResolvedValue([]);
    const user = userEvent.setup();
    renderUsageView(api);

    const row = (await screen.findByText("gpt-4o")).closest("li");
    expect(row).not.toBeNull();
    const buttons = screen.getAllByRole("button", { name: /Move up/i });
    const second = buttons[1];
    if (!second) {
      throw new Error("Expected a second Move up button");
    }
    await user.click(second);

    // Same element, new place: focus, hover and any text being typed survive a reorder.
    const after = screen.getByText("gpt-4o").closest("li");
    expect(after).toBe(row);
    expect(row?.isConnected).toBe(true);
    expect(
      within(screen.getAllByRole("listitem")[0] ?? document.body).getByText("gpt-4o"),
    ).toBeTruthy();
  });

  it("saves the choice to try the cheapest approved model first", async () => {
    const api = new UgglaApiClient({ csrfToken: "csrf-test" });
    vi.spyOn(api, "getUsageLimits").mockResolvedValue(makeSampleUsageLimits());
    vi.spyOn(api, "listUsage").mockResolvedValue([]);
    const save = vi
      .spyOn(api, "setUsageFallback")
      .mockImplementation((chain: StoredFallbackChain) => Promise.resolve(chain));
    const user = userEvent.setup();
    renderUsageView(api);
    await screen.findByText("claude-sonnet-4");

    const cheapest = screen.getByRole("switch", { name: /Try the cheapest model first/i });
    expect(cheapest).not.toBeChecked();
    await user.click(cheapest);
    await user.click(screen.getByRole("button", { name: /Save fallback chain/i }));
    const dialog = await screen.findByRole("dialog");
    await user.click(within(dialog).getByRole("button", { name: /Confirm/i }));
    await waitFor(() => {
      expect(save).toHaveBeenCalledWith(expect.objectContaining({ cheapest_first: true }));
    });
  });
});

describe("usage summary by model", () => {
  const base = makeSampleUsageRecords().find((r) => r.provider === "anthropic") as UsageRecord;
  const record = (over: Partial<UsageRecord>): UsageRecord => ({ ...base, ...over });

  it("adds requests, tokens and cost per provider/model and keeps the weakest provenance", () => {
    const rows = aggregateUsage([
      record({ id: "a", input_tokens: 1000, output_tokens: 100, cost_micro_eur: 1_000_000 }),
      record({
        id: "b",
        input_tokens: 500,
        output_tokens: 50,
        cost_micro_eur: 500_000,
        figure_kind: "estimated",
      }),
      record({ id: "c", provider: "deepseek", model: "deepseek-flash", cost_micro_eur: null }),
    ]);
    const sonnet = rows.find((r) => r.model === "claude-sonnet-4");
    expect(sonnet).toMatchObject({
      requests: 2,
      inputTokens: 1500,
      outputTokens: 150,
      costMicroEur: 1_500_000,
      kind: "estimated",
    });
    expect(rows).toHaveLength(2);
    expect(rows[0]?.model).toBe("claude-sonnet-4"); // most expensive first
  });

  it("shows one row per model and hides the per-request list until asked", async () => {
    const api = new UgglaApiClient({ csrfToken: "csrf-test" });
    vi.spyOn(api, "getUsageLimits").mockResolvedValue(makeSampleUsageLimits());
    vi.spyOn(api, "listUsage").mockResolvedValue(
      Array.from({ length: 40 }, (_, i) =>
        record({ id: `r${String(i)}`, input_tokens: 100, output_tokens: 10 }),
      ),
    );
    renderUsageView(api);

    const table = await screen.findByRole("table", { name: /by model/i });
    expect(within(table).getAllByRole("row")).toHaveLength(2); // header + one model
    expect(within(table).getByText("40")).toBeInTheDocument(); // requests
    expect(screen.queryByText(/input tokens/i)).not.toBeInTheDocument();

    await userEvent.click(screen.getByText(/recent requests/i));
    const list = screen.getByRole("list", { name: /recent requests/i });
    expect(within(list).getAllByRole("listitem")).toHaveLength(20); // capped
  });

  it("makes the table's scrolling area a named region a keyboard can focus", async () => {
    const api = new UgglaApiClient({ csrfToken: "csrf-test" });
    vi.spyOn(api, "getUsageLimits").mockResolvedValue(makeSampleUsageLimits());
    vi.spyOn(api, "listUsage").mockResolvedValue([record({ id: "r1" })]);
    renderUsageView(api);

    // axe's scrollable-region-focusable: a box that scrolls on a narrow screen must take focus.
    const region = await screen.findByRole("region", { name: /scrollable table/i });
    expect(region).toHaveAttribute("tabindex", "0");
    expect(within(region).getByRole("table", { name: /by model/i })).toBeInTheDocument();
    region.focus();
    expect(region).toHaveFocus();
  });

  it("sizes the bars with a scale, never a width the browser has to animate", async () => {
    const api = new UgglaApiClient({ csrfToken: "csrf-test" });
    vi.spyOn(api, "getUsageLimits").mockResolvedValue(makeSampleUsageLimits());
    vi.spyOn(api, "listUsage").mockResolvedValue([record({ id: "r1" })]);
    const { container } = renderUsageView(api);
    await screen.findAllByRole("progressbar", { name: /Spend vs cap/i });

    const bars = container.querySelectorAll<HTMLElement>(
      ".usage-meter__fill, .usage-meter__reserved, .usage-meter__group",
    );
    expect(bars.length).toBeGreaterThanOrEqual(3);
    for (const el of bars) {
      expect(el.style.width).toBe("");
      const size = Number(el.style.getPropertyValue("--bar"));
      expect(size).toBeGreaterThanOrEqual(0);
      expect(size).toBeLessThanOrEqual(1);
    }
    // The spend bar of the 4.5 of 25 budget is 18% of its track.
    const spend = screen.getAllByRole("progressbar", { name: /Spend vs cap/i })[0];
    const fill = spend?.querySelector<HTMLElement>(".usage-meter__fill");
    expect(Number(fill?.style.getPropertyValue("--bar"))).toBeCloseTo(0.18, 2);
  });

  it("animates the bars with transform properties in the stylesheet, not width", () => {
    const css = readFileSync("src/tokens/tasks.css", "utf8");
    const rules = css.match(/\.usage-meter__[^{]*\{[^}]*\}/g) ?? [];
    expect(rules.length).toBeGreaterThan(5);
    for (const rule of rules) {
      expect(rule).not.toMatch(/transition:[^;]*\bwidth\b/);
    }
    expect(css).toMatch(/\.usage-meter__fill,[^{]*\{[^}]*transition:\s*scale/);
  });

  it("renders spend progressbars and flags unpriced models honestly instead of showing €0.00", async () => {
    const api = new UgglaApiClient({ csrfToken: "csrf-test" });
    vi.spyOn(api, "getUsageLimits").mockResolvedValue(makeSampleUsageLimits());
    vi.spyOn(api, "listUsage").mockResolvedValue([
      record({
        id: "ds-1",
        provider: "deepseek",
        model: "deepseek-reasoner",
        input_tokens: 120_000,
        output_tokens: 80_000,
        cost_micro_eur: null,
        figure_kind: "computed",
      }),
    ]);
    renderUsageView(api);

    const bars = await screen.findAllByRole("progressbar", { name: /Spend vs cap/i });
    expect(bars.length).toBeGreaterThanOrEqual(2);
    expect(bars[0]).toHaveAttribute("aria-valuenow", "18");

    expect(
      await screen.findByText(/1 recent requests have token counts without a EUR cost/i),
    ).toBeInTheDocument();
    const table = screen.getByRole("table", { name: /by model/i });
    expect(within(table).getByText("N/A")).toBeInTheDocument();
  });

  it("shows what a coding agent used and its cost in its own currency, apart from the euros", async () => {
    const agent = {
      provider: "claude-code",
      model: "claude-fake-1",
      input_tokens: 3000,
      output_tokens: 200,
      cached_tokens: 2000,
      cost_micro_eur: null,
      reported_cost_micro: 12_500,
      reported_currency: "USD",
      figure_kind: "provider_reported" as const,
    };
    const rows = [
      record({ id: "a-1", ...agent }),
      record({ id: "a-2", ...agent }),
      record({
        id: "g-1",
        ...agent,
        provider: "antigravity",
        model: "default",
        reported_cost_micro: null,
        reported_currency: null,
      }),
    ];
    const [claude] = aggregateUsage(rows);
    expect(claude?.cachedTokens).toBe(4000);
    expect(claude?.costMicroEur).toBe(0);
    expect([...(claude?.reportedCosts ?? [])]).toEqual([["USD", 25_000]]);

    const api = new UgglaApiClient({ csrfToken: "csrf-test" });
    vi.spyOn(api, "getUsageLimits").mockResolvedValue(makeSampleUsageLimits());
    vi.spyOn(api, "listUsage").mockResolvedValue(rows);
    renderUsageView(api);

    const table = await screen.findByRole("table", { name: /by model/i });
    expect(within(table).getByText("$0.025")).toBeInTheDocument();
    expect(within(table).getByText("(4K cached)")).toBeInTheDocument();
    // Nothing is made up for the agent that reports no cost, and no price list is blamed.
    expect(within(table).getByText("N/A")).toBeInTheDocument();
    expect(screen.getByText("6K of the input from the cache")).toBeInTheDocument();
    expect(screen.getByText(/Coding agents reported another \$0\.025/)).toBeInTheDocument();
    expect(screen.getByText(/No cost reported/)).toBeInTheDocument();
    expect(screen.queryByText(/price table does not list/i)).toBeNull();
  });

  it("writes a reported cost that is not money as it is", () => {
    expect(formatReported(1_500_000, "credits", "en")).toBe("1.5 credits");
    expect(formatReported(12_500, "USD", "en")).toBe("$0.0125");
  });

  it("shows the error and not the empty states when usage and limits cannot be loaded", async () => {
    const api = new UgglaApiClient({ csrfToken: "csrf-test" });
    vi.spyOn(api, "getUsageLimits").mockRejectedValue(new Error("Usage service is down"));
    vi.spyOn(api, "listUsage").mockRejectedValue(new Error("Usage service is down"));
    renderUsageView(api);

    expect((await screen.findAllByRole("alert"))[0]).toHaveTextContent("Usage service is down");
    expect(screen.queryByText(/No usage records recorded yet/i)).toBeNull();
    expect(screen.queryByText(/No budgets configured yet/i)).toBeNull();
  });
});
