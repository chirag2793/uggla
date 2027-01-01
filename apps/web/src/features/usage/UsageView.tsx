import * as React from "react";
import { BudgetLevelBanner } from "../coworker/CoworkerTab";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowDown, ArrowUp, BarChart3, Plus, Trash2, Wallet } from "lucide-react";
import { FormattedMessage, useIntl, type IntlShape } from "react-intl";
import { EmptyState } from "../../components/EmptyState";
import type {
  FigureKind,
  LabelledBudgetView,
  ProviderKind,
  StoredFallbackChain,
  StoredFallbackEntry,
  UpsertBudgetReq,
  UsageRecord,
} from "../../api/types";
import {
  Badge,
  type BadgeVariant,
  Banner,
  Button,
  Card,
  ConfirmDialog,
  Input,
  Select,
  type SelectOption,
  Skeleton,
  Switch,
  Tooltip,
} from "../../components/ui";
import { PageHeader } from "../../components/PageHeader";
import { formatExplicitTimestamp } from "../../i18n";
import { useUgglaApp } from "../../state/sessionStore";

const PROVIDER_OPTIONS: readonly SelectOption[] = [
  { value: "anthropic", label: "anthropic" },
  { value: "openai", label: "openai" },
  { value: "gemini", label: "gemini" },
  { value: "deepseek", label: "deepseek" },
  { value: "openai_compat", label: "openai_compat" },
  { value: "fake", label: "fake" },
];

type Wording = Readonly<Record<string, { readonly id: string; readonly defaultMessage: string }>>;

/** What the server's own words mean to a person. */
const SCOPE_WORDS: Wording = {
  org: { id: "usage.scopeOrg", defaultMessage: "Everything" },
  bot: { id: "usage.scopeBot", defaultMessage: "One bot" },
  session: { id: "usage.scopeSession", defaultMessage: "One chat" },
};
const PERIOD_WORDS: Wording = {
  daily: { id: "usage.periodDaily", defaultMessage: "Per day" },
  monthly: { id: "usage.periodMonthly", defaultMessage: "Per month" },
  total: { id: "usage.periodTotal", defaultMessage: "In total" },
};
const ON_CAP_WORDS: Wording = {
  stop: { id: "usage.onCapStop", defaultMessage: "Stop" },
  ask: { id: "usage.onCapAsk", defaultMessage: "Ask me" },
  degrade: { id: "usage.onCapDegrade", defaultMessage: "Use a cheaper model" },
};
const SOURCE_WORDS: Wording = {
  provider_reported: { id: "usage.sourceReported", defaultMessage: "Reported by provider" },
  computed: { id: "usage.sourceCalculated", defaultMessage: "Calculated" },
  estimated: { id: "usage.sourceEstimated", defaultMessage: "Estimated" },
};

function say(words: Wording, value: string, intl: IntlShape): string {
  const message = Object.entries(words).find(([key]) => key === value)?.[1];
  return message ? intl.formatMessage(message) : value;
}

function optionsOf(words: Wording, intl: IntlShape): SelectOption[] {
  return Object.entries(words).map(([value, message]) => ({
    value,
    label: intl.formatMessage(message),
  }));
}

function isProviderKind(value: string): value is ProviderKind {
  return (
    value === "anthropic" ||
    value === "openai" ||
    value === "gemini" ||
    value === "deepseek" ||
    value === "openai_compat" ||
    value === "fake"
  );
}

function isBudgetScope(value: string): value is UpsertBudgetReq["scope"] {
  return value === "org" || value === "bot" || value === "session";
}

function isBudgetPeriod(value: string): value is UpsertBudgetReq["period"] {
  return value === "daily" || value === "monthly" || value === "total";
}

function isOnCapAction(value: string): value is UpsertBudgetReq["on_cap"] {
  return value === "stop" || value === "ask" || value === "degrade";
}

function formatMicroEur(microEur: number, locale: string): string {
  return new Intl.NumberFormat(locale, {
    style: "currency",
    currency: "EUR",
    minimumFractionDigits: 2,
    maximumFractionDigits: 6,
  }).format(microEur / 1_000_000);
}

/** What an agent reported, in its own currency, which need not be money ("credits"). */
export function formatReported(micro: number, currency: string, locale: string): string {
  const amount = micro / 1_000_000;
  if (!/^[A-Z]{3}$/.test(currency)) {
    return `${new Intl.NumberFormat(locale, { maximumFractionDigits: 6 }).format(amount)} ${currency}`;
  }
  return new Intl.NumberFormat(locale, {
    style: "currency",
    currency,
    minimumFractionDigits: 2,
    maximumFractionDigits: 6,
  }).format(amount);
}

function addReported(
  sums: ReadonlyMap<string, number>,
  more: Iterable<readonly [string, number]>,
): ReadonlyMap<string, number> {
  const out = new Map(sums);
  for (const [currency, micro] of more) {
    out.set(currency, (out.get(currency) ?? 0) + micro);
  }
  return out;
}

/** Euros and reported costs side by side: nothing here knows an exchange rate. */
function costText(row: ModelUsage, locale: string): string | null {
  const parts = [...row.reportedCosts].map(([currency, micro]) =>
    formatReported(micro, currency, locale),
  );
  if (row.pricedRequests > 0) {
    parts.unshift(formatMicroEur(row.costMicroEur, locale));
  }
  return parts.length > 0 ? parts.join(" + ") : null;
}

function badgeVariantForFigureKind(kind: FigureKind): BadgeVariant {
  switch (kind) {
    case "provider_reported":
      return "success";
    case "computed":
      return "info";
    case "estimated":
      return "warning";
  }
}

interface ProvenanceFigureProps {
  readonly label?: string;
  readonly valueText: string;
  readonly kind: FigureKind;
}

/** A figure and where it comes from: the label, the amount and the source, each on its own line
 *  so figures beside each other line up however long the words are. */
function ProvenanceFigure({ label, valueText, kind }: ProvenanceFigureProps): React.ReactElement {
  const intl = useIntl();
  return (
    <span data-testid="provenance-figure" data-kind={kind} className="usage-figure">
      {label ? <span className="usage-figure__label">{label}</span> : null}
      <strong className="usage-figure__value">{valueText}</strong>
      <Badge variant={badgeVariantForFigureKind(kind)}>{say(SOURCE_WORDS, kind, intl)}</Badge>
    </span>
  );
}

export interface ModelUsage {
  readonly provider: string;
  readonly model: string;
  readonly requests: number;
  readonly pricedRequests: number;
  /** Priced by the server's table, but not listed there. An agent's own figures need no price. */
  readonly unpricedRequests: number;
  readonly inputTokens: number;
  readonly outputTokens: number;
  /** The part of the input that came from the provider's cache. */
  readonly cachedTokens: number;
  readonly costMicroEur: number;
  /** What coding agents reported, by currency, in millionths. */
  readonly reportedCosts: ReadonlyMap<string, number>;
  /** The weakest provenance among the rows added together. */
  readonly kind: FigureKind;
}

const KIND_STRENGTH: Readonly<Record<FigureKind, number>> = {
  provider_reported: 0,
  computed: 1,
  estimated: 2,
};

/** One row per provider/model, most expensive first (with token tie-breaker). */
/** A bar's size as the CSS variables the stylesheet scales it by (0 to 1). */
function bar(percent: number, from = 0): React.CSSProperties {
  const share = Math.min(Math.max(percent, 0), 100);
  // A figure above zero always draws something you can see.
  const shown = share > 0 && share < 1 ? 1 : share;
  return { "--bar": shown / 100, "--from": from / 100 } as React.CSSProperties;
}

export function aggregateUsage(records: readonly UsageRecord[]): ModelUsage[] {
  const byModel = new Map<string, ModelUsage>();
  for (const r of records) {
    const key = `${r.provider}\u0000${r.model}`;
    const prev = byModel.get(key);
    const kind =
      prev && KIND_STRENGTH[prev.kind] > KIND_STRENGTH[r.figure_kind] ? prev.kind : r.figure_kind;
    const hasPrice = r.cost_micro_eur !== null;
    const needsPrice = !hasPrice && r.figure_kind !== "provider_reported";
    byModel.set(key, {
      provider: r.provider,
      model: r.model,
      requests: (prev?.requests ?? 0) + 1,
      pricedRequests: (prev?.pricedRequests ?? 0) + (hasPrice ? 1 : 0),
      unpricedRequests: (prev?.unpricedRequests ?? 0) + (needsPrice ? 1 : 0),
      inputTokens: (prev?.inputTokens ?? 0) + (r.input_tokens ?? 0),
      outputTokens: (prev?.outputTokens ?? 0) + (r.output_tokens ?? 0),
      cachedTokens: (prev?.cachedTokens ?? 0) + (r.cached_tokens ?? 0),
      reportedCosts: addReported(
        prev?.reportedCosts ?? new Map(),
        r.reported_cost_micro === null
          ? []
          : [[r.reported_currency ?? "USD", r.reported_cost_micro]],
      ),
      costMicroEur: (prev?.costMicroEur ?? 0) + (r.cost_micro_eur ?? 0),
      kind,
    });
  }
  return [...byModel.values()].sort(
    (a, b) =>
      b.costMicroEur - a.costMicroEur ||
      b.inputTokens + b.outputTokens - (a.inputTokens + a.outputTokens),
  );
}

const RECENT_REQUESTS_SHOWN = 20;

export function UsageView(): React.ReactElement {
  const { api, timeZone } = useUgglaApp();
  const intl = useIntl();
  const queryClient = useQueryClient();

  const limitsQuery = useQuery({
    queryKey: ["usage", "limits"],
    queryFn: () => api.getUsageLimits(),
  });

  const usageQuery = useQuery({
    queryKey: ["usage", "records"],
    queryFn: () => api.listUsage(),
  });

  const [editingBudgetId, setEditingBudgetId] = React.useState<string | null>(null);
  const [scope, setScope] = React.useState<UpsertBudgetReq["scope"]>("org");
  const [scopeId, setScopeId] = React.useState<string>("");
  const [period, setPeriod] = React.useState<UpsertBudgetReq["period"]>("monthly");
  const [capEurInput, setCapEurInput] = React.useState<string>("25");
  const [onCap, setOnCap] = React.useState<UpsertBudgetReq["on_cap"]>("ask");
  const [budgetError, setBudgetError] = React.useState<string | null>(null);
  const [statusBanner, setStatusBanner] = React.useState<string | null>(null);

  const [chain, setChain] = React.useState<StoredFallbackEntry[]>([]);
  const [userApproved, setUserApproved] = React.useState<boolean>(false);
  const [cheapestFirst, setCheapestFirst] = React.useState<boolean>(false);
  const [chainDirty, setChainDirty] = React.useState<boolean>(false);
  const [newProvider, setNewProvider] = React.useState<ProviderKind>("anthropic");
  const [newModel, setNewModel] = React.useState<string>("");
  const [fallbackError, setFallbackError] = React.useState<string | null>(null);
  const [confirmFallbackOpen, setConfirmFallbackOpen] = React.useState<boolean>(false);
  // A row keeps its key when it moves: the entry itself (and which copy of it, should the same
  // provider and model be listed twice), never its place in the list.
  const chainKeys = React.useMemo(() => {
    const seen = new Map<string, number>();
    return chain.map((entry) => {
      const base = `${entry.provider}/${entry.model}`;
      const nth = (seen.get(base) ?? 0) + 1;
      seen.set(base, nth);
      return `${base}#${String(nth)}`;
    });
  }, [chain]);

  React.useEffect(() => {
    if (limitsQuery.data && !chainDirty) {
      setChain(limitsQuery.data.fallback_chain.chain);
      setUserApproved(limitsQuery.data.fallback_chain.user_approved);
      setCheapestFirst(limitsQuery.data.fallback_chain.cheapest_first ?? false);
    }
  }, [limitsQuery.data, chainDirty]);

  const upsertBudgetMutation = useMutation({
    mutationFn: (req: UpsertBudgetReq) => api.upsertBudget(req),
    onSuccess: async () => {
      setBudgetError(null);
      setEditingBudgetId(null);
      setStatusBanner(
        intl.formatMessage({
          id: "usage.budgetSaved",
          defaultMessage: "Budget configuration saved.",
        }),
      );
      await queryClient.invalidateQueries({ queryKey: ["usage", "limits"] });
    },
    onError: (err: unknown) => {
      const msg = err instanceof Error ? err.message : "Failed to save budget.";
      setBudgetError(msg);
    },
  });

  const saveFallbackMutation = useMutation({
    mutationFn: (payload: StoredFallbackChain) => api.setUsageFallback(payload),
    onSuccess: async (saved) => {
      setChain(saved.chain);
      setUserApproved(saved.user_approved);
      setCheapestFirst(saved.cheapest_first ?? false);
      setChainDirty(false);
      setConfirmFallbackOpen(false);
      setFallbackError(null);
      setStatusBanner(
        intl.formatMessage({
          id: "usage.fallbackSaved",
          defaultMessage: "Model fallback chain saved.",
        }),
      );
      await queryClient.invalidateQueries({ queryKey: ["usage", "limits"] });
    },
    onError: (err: unknown) => {
      setConfirmFallbackOpen(false);
      const msg = err instanceof Error ? err.message : "Failed to save fallback chain.";
      setFallbackError(msg);
    },
  });

  const handleEditBudget = (budget: LabelledBudgetView): void => {
    setEditingBudgetId(budget.id);
    setScope(budget.scope);
    setScopeId(budget.scope_id ?? "");
    setPeriod(budget.period);
    setCapEurInput(String(budget.cap_micro_eur / 1_000_000));
    setOnCap(budget.on_cap);
    setBudgetError(null);
  };

  const handleResetBudgetForm = (): void => {
    setEditingBudgetId(null);
    setScope("org");
    setScopeId("");
    setPeriod("monthly");
    setCapEurInput("25");
    setOnCap("ask");
    setBudgetError(null);
  };

  const handleBudgetSubmit = (event: React.SyntheticEvent<HTMLFormElement>): void => {
    event.preventDefault();
    const parsedEur = Number(capEurInput.trim());
    if (!Number.isFinite(parsedEur) || parsedEur < 0) {
      setBudgetError(
        intl.formatMessage({
          id: "usage.invalidBudgetCap",
          defaultMessage: "Budget cap must be a non-negative EUR amount.",
        }),
      );
      return;
    }

    const trimmedScopeId = scopeId.trim();
    if (scope !== "org" && trimmedScopeId.length === 0) {
      setBudgetError(
        intl.formatMessage({
          id: "usage.missingScopeId",
          defaultMessage: "Scope ID is required for bot or session budgets.",
        }),
      );
      return;
    }

    const req: UpsertBudgetReq = {
      id: editingBudgetId,
      scope,
      scope_id: scope === "org" ? null : trimmedScopeId,
      period,
      cap_micro_eur: Math.round(parsedEur * 1_000_000),
      on_cap: onCap,
    };

    upsertBudgetMutation.mutate(req);
  };

  const handleAddFallback = (): void => {
    const trimmedModel = newModel.trim();
    if (trimmedModel.length === 0) {
      setFallbackError(
        intl.formatMessage({
          id: "usage.fallbackModelRequired",
          defaultMessage: "Enter a model identifier before adding a fallback entry.",
        }),
      );
      return;
    }
    setFallbackError(null);
    setChainDirty(true);
    setChain((prev) => [...prev, { provider: newProvider, model: trimmedModel }]);
    setNewModel("");
  };

  const handleMoveFallback = (index: number, delta: -1 | 1): void => {
    const targetIndex = index + delta;
    if (targetIndex < 0 || targetIndex >= chain.length) {
      return;
    }
    setChainDirty(true);
    setChain((prev) => {
      const next = [...prev];
      const current = next[index];
      const target = next[targetIndex];
      if (!current || !target) {
        return prev;
      }
      next[index] = target;
      next[targetIndex] = current;
      return next;
    });
  };

  const handleRemoveFallback = (index: number): void => {
    setChainDirty(true);
    setChain((prev) => prev.filter((_, idx) => idx !== index));
  };

  const handleConfirmFallbackSave = (): void => {
    saveFallbackMutation.mutate({
      user_approved: userApproved,
      chain,
      cheapest_first: cheapestFirst,
    });
  };

  const limits = limitsQuery.data;
  const usageRecords = usageQuery.data ?? [];
  const modelRows = aggregateUsage(usageRecords);
  const recentRecords = [...usageRecords]
    .sort((a, b) => b.created_at.localeCompare(a.created_at))
    .slice(0, RECENT_REQUESTS_SHOWN);
  const totalInputTokens = modelRows.reduce((sum, r) => sum + r.inputTokens, 0);
  const totalOutputTokens = modelRows.reduce((sum, r) => sum + r.outputTokens, 0);
  const totalTokens = totalInputTokens + totalOutputTokens;
  const totalCachedTokens = modelRows.reduce((sum, r) => sum + r.cachedTokens, 0);
  const reportedCosts = modelRows.reduce<ReadonlyMap<string, number>>(
    (sums, r) => addReported(sums, r.reportedCosts),
    new Map(),
  );
  const unpricedCount = modelRows.reduce((sum, r) => sum + r.unpricedRequests, 0);
  const maxModelTokens = Math.max(1, ...modelRows.map((r) => r.inputTokens + r.outputTokens));
  const inputSharePct = totalTokens > 0 ? Math.round((totalInputTokens / totalTokens) * 100) : 0;
  const loadError = limitsQuery.error ?? usageQuery.error;
  // The banner says why nothing is listed; "nothing recorded" would be a second, wrong answer.
  const usageFailedWithNothing = usageQuery.isError && modelRows.length === 0;

  return (
    <section className="stack usage-page" aria-labelledby="usage-page-title">
      <PageHeader
        titleId="usage-page-title"
        level={2}
        title={<FormattedMessage id="usage.title" defaultMessage="Usage & Limits" />}
        description={
          <FormattedMessage
            id="usage.sourceNotice"
            defaultMessage="What your providers have been used for. Each figure says whether the provider reported it, or Uggla calculated or estimated it."
          />
        }
      />

      {statusBanner ? (
        <Banner variant="info" role="status">
          {statusBanner}
        </Banner>
      ) : null}

      {loadError ? (
        <Banner
          variant="danger"
          role="alert"
          title={intl.formatMessage({
            id: "error.genericTitle",
            defaultMessage: "Something went wrong",
          })}
        >
          {loadError instanceof Error ? loadError.message : String(loadError)}
        </Banner>
      ) : null}

      <section
        className="stack"
        aria-label={intl.formatMessage({
          id: "usage.summaryTitle",
          defaultMessage: "Usage summary",
        })}
      >
        {limitsQuery.isLoading ? (
          <div className="usage-kpi-grid" role="status">
            <span className="sr-only">
              <FormattedMessage id="common.loading" defaultMessage="Loading..." />
            </span>
            <Skeleton height="5.5rem" />
            <Skeleton height="5.5rem" />
            <Skeleton height="5.5rem" />
          </div>
        ) : limits ? (
          <div className="usage-kpi-grid">
            <Card
              as="div"
              className="usage-kpi"
              title={intl.formatMessage({
                id: "usage.totalCostLabel",
                defaultMessage: "Total cost",
              })}
            >
              <div className="stack stack--sm">
                <ProvenanceFigure
                  valueText={formatMicroEur(limits.usage_summary.total_cost_micro_eur, intl.locale)}
                  kind={limits.usage_summary.cost_figure_kind}
                />
                {reportedCosts.size > 0 ? (
                  <small className="usage-kpi__sub">
                    <FormattedMessage
                      id="usage.reportedCostHint"
                      defaultMessage="Coding agents reported another {amount} for recent requests. It is not converted and counts towards no budget."
                      values={{
                        amount: [...reportedCosts]
                          .map(([currency, micro]) => formatReported(micro, currency, intl.locale))
                          .join(" + "),
                      }}
                    />
                  </small>
                ) : null}
                {unpricedCount > 0 ? (
                  <small className="usage-kpi__sub">
                    <FormattedMessage
                      id="usage.unpricedSummaryHint"
                      defaultMessage="{count} requests have no server price-table rate"
                      values={{ count: intl.formatNumber(unpricedCount) }}
                    />
                  </small>
                ) : null}
              </div>
            </Card>
            <Card
              as="div"
              className="usage-kpi"
              title={intl.formatMessage({ id: "usage.requestsLabel", defaultMessage: "Requests" })}
            >
              <div className="stack stack--sm">
                <strong className="usage-kpi__value">
                  {intl.formatNumber(limits.usage_summary.total_records)}
                </strong>
                {modelRows.length > 0 ? (
                  <small className="usage-kpi__sub">
                    <FormattedMessage
                      id="usage.modelsActiveCount"
                      defaultMessage="{count, plural, one {# model} other {# models}} recorded"
                      values={{ count: modelRows.length }}
                    />
                  </small>
                ) : null}
              </div>
            </Card>
            <Card
              as="div"
              className="usage-kpi"
              title={intl.formatMessage({ id: "usage.tokensLabel", defaultMessage: "Tokens" })}
            >
              <div className="stack stack--sm">
                <strong className="usage-kpi__value">
                  {intl.formatNumber(totalTokens, { notation: "compact" })}
                </strong>
                {totalTokens > 0 ? (
                  <>
                    <div
                      className="usage-meter__track"
                      role="img"
                      aria-label={intl.formatMessage(
                        { id: "usage.tokenSplit", defaultMessage: "{input} in, {output} out" },
                        {
                          input: intl.formatNumber(totalInputTokens, { notation: "compact" }),
                          output: intl.formatNumber(totalOutputTokens, { notation: "compact" }),
                        },
                      )}
                    >
                      <span className="usage-meter__secondary" />
                      <span className="usage-meter__fill" style={bar(inputSharePct)} />
                    </div>
                    <small className="usage-kpi__sub">
                      <FormattedMessage
                        id="usage.tokenSplit"
                        defaultMessage="{input} in, {output} out"
                        values={{
                          input: intl.formatNumber(totalInputTokens, { notation: "compact" }),
                          output: intl.formatNumber(totalOutputTokens, { notation: "compact" }),
                        }}
                      />
                    </small>
                    {totalCachedTokens > 0 ? (
                      <small className="usage-kpi__sub">
                        <FormattedMessage
                          id="usage.cachedTokens"
                          defaultMessage="{count} of the input from the cache"
                          values={{
                            count: intl.formatNumber(totalCachedTokens, { notation: "compact" }),
                          }}
                        />
                      </small>
                    ) : null}
                  </>
                ) : null}
              </div>
            </Card>
          </div>
        ) : null}
      </section>

      <Card
        as="section"
        title={intl.formatMessage({
          id: "usage.budgetsTitle",
          defaultMessage: "Budgets & spend caps",
        })}
        description={intl.formatMessage({
          id: "usage.budgetsDescription",
          defaultMessage:
            "Configure metered EUR spending caps and enforcement behavior when limits are reached.",
        })}
      >
        <div className="stack">
          {limits && limits.budgets.length > 0 ? (
            <div className="stack">
              {limits.budgets.map((budget) => {
                const cap = budget.cap_micro_eur;
                const spentPct = cap > 0 ? Math.min(100, (budget.spent_micro_eur / cap) * 100) : 0;
                const reservedPct =
                  cap > 0
                    ? Math.min(Math.max(0, 100 - spentPct), (budget.reserved_micro_eur / cap) * 100)
                    : 0;
                const displayPct = Math.round(spentPct);
                const level = spentPct >= 100 ? "danger" : spentPct >= 80 ? "warn" : "ok";
                return (
                  <article key={budget.id} className="ui-card usage-budget-card">
                    <div className="ui-card__header">
                      <div>
                        <h3 className="ui-card__title">
                          <FormattedMessage
                            id="usage.budgetScopeHeading"
                            defaultMessage="{scope} ({period})"
                            values={{
                              scope: say(SCOPE_WORDS, budget.scope, intl),
                              period: say(PERIOD_WORDS, budget.period, intl),
                            }}
                          />
                        </h3>
                        {budget.scope_id && budget.scope !== "org" ? (
                          <p className="ui-card__description">{budget.scope_id}</p>
                        ) : null}
                        <BudgetLevelBanner budget={budget} />
                      </div>
                      <div className="cluster">
                        <Badge variant="neutral">{say(ON_CAP_WORDS, budget.on_cap, intl)}</Badge>
                        <Button
                          variant="secondary"
                          size="sm"
                          onClick={() => {
                            handleEditBudget(budget);
                          }}
                        >
                          <FormattedMessage id="usage.editBudget" defaultMessage="Edit budget" />
                        </Button>
                      </div>
                    </div>
                    <div className="usage-budget-meter">
                      <div className="usage-budget-meter__head">
                        <span>
                          <FormattedMessage
                            id="usage.budgetProgressLabel"
                            defaultMessage="Spend vs cap"
                          />
                        </span>
                        <strong>{displayPct}%</strong>
                      </div>
                      <div
                        className="usage-meter__track usage-meter__track--lg"
                        role="progressbar"
                        aria-label={intl.formatMessage({
                          id: "usage.budgetProgressLabel",
                          defaultMessage: "Spend vs cap",
                        })}
                        aria-valuemin={0}
                        aria-valuemax={100}
                        aria-valuenow={displayPct}
                      >
                        <span
                          className="usage-meter__fill"
                          data-level={level}
                          style={bar(spentPct)}
                        />
                        {reservedPct > 0 ? (
                          <span
                            className="usage-meter__reserved"
                            style={bar(reservedPct, spentPct)}
                          />
                        ) : null}
                      </div>
                    </div>
                    <div className="usage-budget-metrics">
                      <ProvenanceFigure
                        label={intl.formatMessage({
                          id: "usage.budgetSpentLabel",
                          defaultMessage: "Spent",
                        })}
                        valueText={formatMicroEur(budget.spent_micro_eur, intl.locale)}
                        kind={budget.spent_figure_kind}
                      />
                      <ProvenanceFigure
                        label={intl.formatMessage({
                          id: "usage.budgetReservedLabel",
                          defaultMessage: "Reserved",
                        })}
                        valueText={formatMicroEur(budget.reserved_micro_eur, intl.locale)}
                        kind="computed"
                      />
                      <ProvenanceFigure
                        label={intl.formatMessage({
                          id: "usage.budgetRemainingLabel",
                          defaultMessage: "Remaining",
                        })}
                        valueText={formatMicroEur(budget.remaining_micro_eur, intl.locale)}
                        kind="computed"
                      />
                      <ProvenanceFigure
                        label={intl.formatMessage({
                          id: "usage.budgetCapLabel",
                          defaultMessage: "Cap",
                        })}
                        valueText={formatMicroEur(budget.cap_micro_eur, intl.locale)}
                        kind={budget.cap_figure_kind}
                      />
                    </div>
                  </article>
                );
              })}
            </div>
          ) : limitsQuery.isError && limits === undefined ? null : (
            <EmptyState
              icon={Wallet}
              title={intl.formatMessage({
                id: "usage.noBudgetsTitle",
                defaultMessage: "No spend caps",
              })}
            >
              <FormattedMessage id="usage.noBudgets" defaultMessage="No budgets configured yet." />
            </EmptyState>
          )}

          <form
            onSubmit={handleBudgetSubmit}
            className="stack"
            aria-label={intl.formatMessage({
              id: "usage.budgetFormLabel",
              defaultMessage: "Configure budget",
            })}
          >
            {budgetError ? (
              <Banner variant="danger" role="alert">
                {budgetError}
              </Banner>
            ) : null}

            <div className="cluster">
              <Select
                label={intl.formatMessage({
                  id: "usage.scopeLabel",
                  defaultMessage: "Scope",
                })}
                options={optionsOf(SCOPE_WORDS, intl)}
                value={scope}
                onValueChange={(next) => {
                  if (isBudgetScope(next)) {
                    setScope(next);
                  }
                }}
              />
              {scope !== "org" ? (
                <Input
                  label={intl.formatMessage({
                    id: "usage.scopeIdLabel",
                    defaultMessage: "Scope ID",
                  })}
                  value={scopeId}
                  onChange={(e) => {
                    setScopeId(e.target.value);
                  }}
                  placeholder="UUID"
                />
              ) : null}
              <Select
                label={intl.formatMessage({
                  id: "usage.periodLabel",
                  defaultMessage: "Period",
                })}
                options={optionsOf(PERIOD_WORDS, intl)}
                value={period}
                onValueChange={(next) => {
                  if (isBudgetPeriod(next)) {
                    setPeriod(next);
                  }
                }}
              />
              <Input
                label={intl.formatMessage({
                  id: "usage.capEurLabel",
                  defaultMessage: "Budget cap (EUR)",
                })}
                type="number"
                min="0"
                step="0.01"
                value={capEurInput}
                onChange={(e) => {
                  setCapEurInput(e.target.value);
                }}
                required
              />
              <Select
                label={intl.formatMessage({
                  id: "usage.onCapLabel",
                  defaultMessage: "On cap",
                })}
                options={optionsOf(ON_CAP_WORDS, intl)}
                value={onCap}
                onValueChange={(next) => {
                  if (isOnCapAction(next)) {
                    setOnCap(next);
                  }
                }}
              />
            </div>

            <div className="cluster">
              <Button type="submit" variant="primary" disabled={upsertBudgetMutation.isPending}>
                <FormattedMessage id="usage.saveBudget" defaultMessage="Save budget" />
              </Button>
              {editingBudgetId ? (
                <Button variant="secondary" onClick={handleResetBudgetForm}>
                  <FormattedMessage id="common.cancel" defaultMessage="Cancel" />
                </Button>
              ) : null}
            </div>
          </form>
        </div>
      </Card>

      <Card
        as="section"
        title={intl.formatMessage({
          id: "usage.fallbackChain",
          defaultMessage: "Model fallback chain",
        })}
        description={intl.formatMessage({
          id: "usage.fallbackDescription",
          defaultMessage:
            "Configure an explicit, user-approved fallback order used when a primary provider is unavailable or capped.",
        })}
      >
        <div className="stack">
          {fallbackError ? (
            <Banner variant="danger" role="alert">
              {fallbackError}
            </Banner>
          ) : null}

          {chain.length > 0 ? (
            <ol className="stack">
              {chain.map((entry, index) => (
                <li key={chainKeys[index] ?? String(index)} className="cluster">
                  <Badge variant="neutral">
                    {intl.formatMessage(
                      {
                        id: "usage.fallbackPriorityRank",
                        defaultMessage: "#{rank}",
                      },
                      { rank: index + 1 },
                    )}
                  </Badge>
                  <Badge variant="info">{entry.provider}</Badge>
                  <span>{entry.model}</span>
                  <Tooltip
                    content={intl.formatMessage(
                      {
                        id: "usage.moveUp",
                        defaultMessage: "Move up {model}",
                      },
                      { model: entry.model },
                    )}
                  >
                    <Button
                      variant="ghost"
                      size="sm"
                      disabled={index === 0}
                      aria-label={intl.formatMessage(
                        {
                          id: "usage.moveUp",
                          defaultMessage: "Move up {model}",
                        },
                        { model: entry.model },
                      )}
                      onClick={() => {
                        handleMoveFallback(index, -1);
                      }}
                    >
                      <ArrowUp size={14} aria-hidden="true" />
                    </Button>
                  </Tooltip>
                  <Tooltip
                    content={intl.formatMessage(
                      {
                        id: "usage.moveDown",
                        defaultMessage: "Move down {model}",
                      },
                      { model: entry.model },
                    )}
                  >
                    <Button
                      variant="ghost"
                      size="sm"
                      disabled={index === chain.length - 1}
                      aria-label={intl.formatMessage(
                        {
                          id: "usage.moveDown",
                          defaultMessage: "Move down {model}",
                        },
                        { model: entry.model },
                      )}
                      onClick={() => {
                        handleMoveFallback(index, 1);
                      }}
                    >
                      <ArrowDown size={14} aria-hidden="true" />
                    </Button>
                  </Tooltip>
                  <Tooltip
                    content={intl.formatMessage(
                      {
                        id: "usage.removeFallback",
                        defaultMessage: "Remove fallback {model}",
                      },
                      { model: entry.model },
                    )}
                  >
                    <Button
                      variant="danger"
                      size="sm"
                      aria-label={intl.formatMessage(
                        {
                          id: "usage.removeFallback",
                          defaultMessage: "Remove fallback {model}",
                        },
                        { model: entry.model },
                      )}
                      onClick={() => {
                        handleRemoveFallback(index);
                      }}
                    >
                      <Trash2 size={14} aria-hidden="true" />
                    </Button>
                  </Tooltip>
                </li>
              ))}
            </ol>
          ) : (
            <p>
              <FormattedMessage
                id="usage.emptyFallbackChain"
                defaultMessage="No fallback models configured."
              />
            </p>
          )}

          <div className="cluster">
            <Select
              label={intl.formatMessage({
                id: "usage.fallbackProviderLabel",
                defaultMessage: "Fallback provider",
              })}
              options={PROVIDER_OPTIONS}
              value={newProvider}
              onValueChange={(next) => {
                if (isProviderKind(next)) {
                  setNewProvider(next);
                }
              }}
            />
            <Input
              label={intl.formatMessage({
                id: "usage.fallbackModelLabel",
                defaultMessage: "Fallback model",
              })}
              value={newModel}
              onChange={(e) => {
                setNewModel(e.target.value);
              }}
              placeholder="claude-sonnet-4"
            />
            <Button variant="secondary" onClick={handleAddFallback}>
              <Plus size={14} aria-hidden="true" />
              <FormattedMessage id="usage.addFallback" defaultMessage="Add fallback" />
            </Button>
          </div>

          <Switch
            label={intl.formatMessage({
              id: "usage.approveFallbackLabel",
              defaultMessage: "Approve model fallback chain",
            })}
            description={intl.formatMessage({
              id: "usage.approveFallbackDescription",
              defaultMessage:
                "Fallback routing only occurs when explicitly approved by the operator.",
            })}
            checked={userApproved}
            onCheckedChange={(checked) => {
              setChainDirty(true);
              setUserApproved(checked);
            }}
          />

          <Switch
            label={intl.formatMessage({
              id: "usage.cheapestFirstLabel",
              defaultMessage: "Try the cheapest model first",
            })}
            description={intl.formatMessage({
              id: "usage.cheapestFirstDescription",
              defaultMessage:
                "When a model keeps failing, try the approved models from cheapest to dearest instead of in the order listed. Only models on the same provider are tried, and only before an answer has started.",
            })}
            checked={cheapestFirst}
            onCheckedChange={(checked) => {
              setChainDirty(true);
              setCheapestFirst(checked);
            }}
          />

          <div>
            <Button
              variant="primary"
              disabled={!userApproved || saveFallbackMutation.isPending}
              onClick={() => {
                setConfirmFallbackOpen(true);
              }}
            >
              <FormattedMessage id="usage.saveFallbackChain" defaultMessage="Save fallback chain" />
            </Button>
          </div>
        </div>
      </Card>

      <ConfirmDialog
        open={confirmFallbackOpen}
        onOpenChange={setConfirmFallbackOpen}
        title={intl.formatMessage({
          id: "usage.confirmFallbackTitle",
          defaultMessage: "Confirm model fallback chain",
        })}
        description={intl.formatMessage({
          id: "usage.confirmFallbackDescription",
          defaultMessage: "Confirm saving this user-approved fallback routing chain.",
        })}
        confirmVariant="primary"
        isConfirming={saveFallbackMutation.isPending}
        onConfirm={handleConfirmFallbackSave}
      />

      <Card
        as="section"
        title={intl.formatMessage({ id: "usage.byModelTitle", defaultMessage: "By model" })}
      >
        {usageQuery.isLoading ? (
          <div className="stack" role="status">
            <span className="sr-only">
              <FormattedMessage id="common.loading" defaultMessage="Loading..." />
            </span>
            <Skeleton height="4rem" />
            <Skeleton height="6rem" />
          </div>
        ) : usageFailedWithNothing ? null : modelRows.length === 0 ? (
          <EmptyState
            icon={BarChart3}
            title={intl.formatMessage({
              id: "usage.noRecordsTitle",
              defaultMessage: "Nothing recorded yet",
            })}
          >
            <FormattedMessage
              id="usage.noRecords"
              defaultMessage="No usage records recorded yet."
            />
          </EmptyState>
        ) : (
          <div className="stack">
            {unpricedCount > 0 ? (
              <Banner variant="info" role="status">
                <FormattedMessage
                  id="usage.unpricedNotice"
                  defaultMessage="{count} recent requests have token counts without a EUR cost figure because the server's price table does not list their exact model ID (for example deepseek-reasoner)."
                  values={{ count: intl.formatNumber(unpricedCount) }}
                />
              </Banner>
            ) : null}
            <div
              className="usage-chart"
              aria-label={intl.formatMessage({
                id: "usage.distributionLabel",
                defaultMessage: "Token distribution by model",
              })}
            >
              {modelRows.map((row) => {
                const rowTokens = row.inputTokens + row.outputTokens;
                const widthPct =
                  totalTokens > 0 ? Math.max(2, Math.round((rowTokens / maxModelTokens) * 100)) : 0;
                const inRatio = rowTokens > 0 ? Math.round((row.inputTokens / rowTokens) * 100) : 0;
                const cost = costText(row, intl.locale);
                return (
                  <div key={`bar-${row.provider}/${row.model}`} className="usage-chart__row">
                    <div className="usage-chart__meta">
                      <span className="usage-chart__model">
                        {row.provider} / {row.model}
                      </span>
                      <span className="usage-chart__stats">
                        {intl.formatNumber(rowTokens, { notation: "compact" })} ·{" "}
                        {cost ??
                          (row.unpricedRequests > 0 ? (
                            <FormattedMessage
                              id="usage.unpricedTag"
                              defaultMessage="No price rate"
                            />
                          ) : (
                            <FormattedMessage
                              id="usage.noCostReported"
                              defaultMessage="No cost reported"
                            />
                          ))}
                      </span>
                    </div>
                    <div className="usage-meter__track">
                      <span className="usage-meter__group" style={bar(widthPct)}>
                        <span
                          className="usage-meter__part"
                          style={{ width: `${String(inRatio)}%` }}
                        />
                        <span
                          className="usage-meter__part usage-meter__part--secondary"
                          style={{ width: `${String(100 - inRatio)}%` }}
                        />
                      </span>
                    </div>
                  </div>
                );
              })}
            </div>
            <div
              className="usage-table-wrap"
              role="region"
              // It scrolls sideways on a narrow screen, so a keyboard must be able to reach it.
              // eslint-disable-next-line jsx-a11y/no-noninteractive-tabindex
              tabIndex={0}
              aria-label={intl.formatMessage({
                id: "usage.tableRegion",
                defaultMessage: "Usage by model, scrollable table",
              })}
            >
              <table
                className="usage-table"
                aria-label={intl.formatMessage({
                  id: "usage.byModelTitle",
                  defaultMessage: "By model",
                })}
              >
                <thead>
                  <tr>
                    <th scope="col">
                      <FormattedMessage id="usage.modelColumn" defaultMessage="Model" />
                    </th>
                    <th scope="col">
                      <FormattedMessage id="usage.requestsLabel" defaultMessage="Requests" />
                    </th>
                    <th scope="col">
                      <FormattedMessage id="usage.tokensLabel" defaultMessage="Tokens" />
                    </th>
                    <th scope="col">
                      <FormattedMessage id="usage.costLabel" defaultMessage="Cost" />
                    </th>
                    <th scope="col">
                      <FormattedMessage id="usage.sourceColumn" defaultMessage="Source" />
                    </th>
                  </tr>
                </thead>
                <tbody>
                  {modelRows.map((row) => {
                    return (
                      <tr key={`${row.provider}/${row.model}`}>
                        <td>
                          {row.provider} / {row.model}
                        </td>
                        <td>{intl.formatNumber(row.requests)}</td>
                        <td
                          title={intl.formatMessage(
                            { id: "usage.tokenSplit", defaultMessage: "{input} in, {output} out" },
                            {
                              input: intl.formatNumber(row.inputTokens),
                              output: intl.formatNumber(row.outputTokens),
                            },
                          )}
                        >
                          {intl.formatNumber(row.inputTokens + row.outputTokens, {
                            notation: "compact",
                          })}
                          {row.cachedTokens > 0 ? (
                            <>
                              {" "}
                              <small>
                                <FormattedMessage
                                  id="usage.cachedTokensShort"
                                  defaultMessage="({count} cached)"
                                  values={{
                                    count: intl.formatNumber(row.cachedTokens, {
                                      notation: "compact",
                                    }),
                                  }}
                                />
                              </small>
                            </>
                          ) : null}
                        </td>
                        <td>
                          {costText(row, intl.locale) ?? (
                            <FormattedMessage id="usage.unavailable" defaultMessage="N/A" />
                          )}
                        </td>
                        <td>
                          <Badge variant={badgeVariantForFigureKind(row.kind)}>
                            {say(SOURCE_WORDS, row.kind, intl)}
                          </Badge>
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
            <details>
              <summary>
                <FormattedMessage id="usage.recentRequests" defaultMessage="Recent requests" />
              </summary>
              <ul
                className="stack clean-list"
                aria-label={intl.formatMessage({
                  id: "usage.recentRequests",
                  defaultMessage: "Recent requests",
                })}
              >
                {recentRecords.map((record) => (
                  <li key={record.id} className="cluster row-between">
                    <span>{formatExplicitTimestamp(record.created_at, timeZone, intl.locale)}</span>
                    <span>{record.model}</span>
                    <span>
                      {record.cost_micro_eur !== null
                        ? formatMicroEur(record.cost_micro_eur, intl.locale)
                        : record.reported_cost_micro !== null
                          ? formatReported(
                              record.reported_cost_micro,
                              record.reported_currency ?? "USD",
                              intl.locale,
                            )
                          : intl.formatMessage({ id: "usage.unavailable", defaultMessage: "N/A" })}
                    </span>
                  </li>
                ))}
              </ul>
            </details>
          </div>
        )}
      </Card>
    </section>
  );
}
