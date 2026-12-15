import * as React from "react";
import { BudgetLevelBanner } from "../coworker/CoworkerTab";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowDown, ArrowUp, Plus, Trash2 } from "lucide-react";
import { FormattedMessage, useIntl } from "react-intl";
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
  Switch,
  Tooltip,
} from "../../components/ui";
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

const SCOPE_OPTIONS: readonly SelectOption[] = [
  { value: "org", label: "org" },
  { value: "bot", label: "bot" },
  { value: "session", label: "session" },
];

const PERIOD_OPTIONS: readonly SelectOption[] = [
  { value: "daily", label: "daily" },
  { value: "monthly", label: "monthly" },
  { value: "total", label: "total" },
];

const ON_CAP_OPTIONS: readonly SelectOption[] = [
  { value: "stop", label: "stop" },
  { value: "ask", label: "ask" },
  { value: "degrade", label: "degrade" },
];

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

function ProvenanceFigure({ label, valueText, kind }: ProvenanceFigureProps): React.ReactElement {
  return (
    <span data-testid="provenance-figure" className="cluster">
      {label ? <span>{label}: </span> : null}
      <strong>{valueText}</strong>
      <Badge variant={badgeVariantForFigureKind(kind)}>{kind}</Badge>
    </span>
  );
}

export interface ModelUsage {
  readonly provider: string;
  readonly model: string;
  readonly requests: number;
  readonly inputTokens: number;
  readonly outputTokens: number;
  readonly costMicroEur: number;
  /** The weakest provenance among the rows added together. */
  readonly kind: FigureKind;
}

const KIND_STRENGTH: Readonly<Record<FigureKind, number>> = {
  provider_reported: 0,
  computed: 1,
  estimated: 2,
};

/** One row per provider/model, most expensive first. */
export function aggregateUsage(records: readonly UsageRecord[]): ModelUsage[] {
  const byModel = new Map<string, ModelUsage>();
  for (const r of records) {
    const key = `${r.provider}\u0000${r.model}`;
    const prev = byModel.get(key);
    const kind =
      prev && KIND_STRENGTH[prev.kind] > KIND_STRENGTH[r.figure_kind] ? prev.kind : r.figure_kind;
    byModel.set(key, {
      provider: r.provider,
      model: r.model,
      requests: (prev?.requests ?? 0) + 1,
      inputTokens: (prev?.inputTokens ?? 0) + (r.input_tokens ?? 0),
      outputTokens: (prev?.outputTokens ?? 0) + (r.output_tokens ?? 0),
      costMicroEur: (prev?.costMicroEur ?? 0) + (r.cost_micro_eur ?? 0),
      kind,
    });
  }
  return [...byModel.values()].sort((a, b) => b.costMicroEur - a.costMicroEur);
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
  const totalTokens = modelRows.reduce((sum, r) => sum + r.inputTokens + r.outputTokens, 0);
  const loadError = limitsQuery.error ?? usageQuery.error;

  return (
    <section className="stack" aria-labelledby="usage-page-title">
      <header className="stack">
        <h1 id="usage-page-title">
          <FormattedMessage id="usage.title" defaultMessage="Usage & Limits" />
        </h1>
        <p className="ui-card__description">
          <FormattedMessage
            id="usage.provenanceNotice"
            defaultMessage="What your providers have been used for. Each figure is labelled provider_reported, computed or estimated."
          />
        </p>
      </header>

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
          <p>
            <FormattedMessage id="common.loading" defaultMessage="Loading..." />
          </p>
        ) : limits ? (
          <div className="cluster">
            <Card
              as="div"
              title={intl.formatMessage({
                id: "usage.totalCostLabel",
                defaultMessage: "Total cost",
              })}
            >
              <ProvenanceFigure
                valueText={formatMicroEur(limits.usage_summary.total_cost_micro_eur, intl.locale)}
                kind={limits.usage_summary.cost_figure_kind}
              />
            </Card>
            <Card
              as="div"
              title={intl.formatMessage({ id: "usage.requestsLabel", defaultMessage: "Requests" })}
            >
              <strong>{intl.formatNumber(limits.usage_summary.total_records)}</strong>
            </Card>
            <Card
              as="div"
              title={intl.formatMessage({ id: "usage.tokensLabel", defaultMessage: "Tokens" })}
            >
              <strong>{intl.formatNumber(totalTokens, { notation: "compact" })}</strong>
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
              {limits.budgets.map((budget) => (
                <article key={budget.id} className="ui-card">
                  <div className="ui-card__header">
                    <div>
                      <h3 className="ui-card__title">
                        <FormattedMessage
                          id="usage.budgetScopeHeading"
                          defaultMessage="{scope} ({period})"
                          values={{ scope: budget.scope, period: budget.period }}
                        />
                      </h3>
                      {budget.scope_id ? (
                        <p className="ui-card__description">{budget.scope_id}</p>
                      ) : null}
                      <BudgetLevelBanner budget={budget} />
                    </div>
                    <div className="cluster">
                      <Badge variant="neutral">{budget.on_cap}</Badge>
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
                  <div className="stack">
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
              ))}
            </div>
          ) : (
            <p>
              <FormattedMessage id="usage.noBudgets" defaultMessage="No budgets configured yet." />
            </p>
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
                options={SCOPE_OPTIONS}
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
                options={PERIOD_OPTIONS}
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
                options={ON_CAP_OPTIONS}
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
                <li key={`${entry.provider}-${entry.model}-${String(index)}`} className="cluster">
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
          <p>
            <FormattedMessage id="common.loading" defaultMessage="Loading..." />
          </p>
        ) : modelRows.length === 0 ? (
          <p>
            <FormattedMessage
              id="usage.noRecords"
              defaultMessage="No usage records recorded yet."
            />
          </p>
        ) : (
          <div className="stack">
            <table
              aria-label={intl.formatMessage({
                id: "usage.byModelTitle",
                defaultMessage: "By model",
              })}
              style={{ width: "100%", borderCollapse: "collapse" }}
            >
              <thead>
                <tr style={{ textAlign: "start" }}>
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
                {modelRows.map((row) => (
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
                    </td>
                    <td>{formatMicroEur(row.costMicroEur, intl.locale)}</td>
                    <td>
                      <Badge variant={badgeVariantForFigureKind(row.kind)}>{row.kind}</Badge>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
            <details>
              <summary>
                <FormattedMessage id="usage.recentRequests" defaultMessage="Recent requests" />
              </summary>
              <ul
                className="stack"
                style={{ listStyle: "none", margin: 0, padding: 0 }}
                aria-label={intl.formatMessage({
                  id: "usage.recentRequests",
                  defaultMessage: "Recent requests",
                })}
              >
                {recentRecords.map((record) => (
                  <li
                    key={record.id}
                    className="cluster"
                    style={{ justifyContent: "space-between" }}
                  >
                    <span>{formatExplicitTimestamp(record.created_at, timeZone, intl.locale)}</span>
                    <span>{record.model}</span>
                    <span>
                      {record.cost_micro_eur !== null
                        ? formatMicroEur(record.cost_micro_eur, intl.locale)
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
