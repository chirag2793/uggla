import * as React from "react";
import { useIntl, type IntlShape } from "react-intl";
import { ApiError } from "../../api/client";
import type { ApprovalView } from "../../api/types";
import { ShieldCheck } from "lucide-react";
import { EmptyState } from "../../components/EmptyState";
import { SafeMarkdown, redactSecrets } from "../../components/SafeMarkdown";
import {
  Badge,
  Banner,
  Button,
  Card,
  ConfirmDialog,
  Skeleton,
  type BadgeVariant,
} from "../../components/ui";
import { PageHeader } from "../../components/PageHeader";
import { useLeaving } from "../../components/useLeaving";
import { announceApprovalsChanged } from "../../state/approvalsChanged";
import { formatExplicitTimestamp } from "../../i18n";
import {
  buildSignedApprovalPayload,
  isApprovalExpired,
  isHighRiskClass,
  isOneAtATime,
  normalizeOrigin,
  type ApprovalDecisionScope,
} from "./decision";

import { StandingRules } from "./StandingRules";

export * from "./decision";
import { useUgglaApp } from "../../state/sessionStore";

/** What approving would do to one of the person's own files, as the lines it changes. Shown only
 *  for actions on their folders, and as plain text: it is the content of their files. */
function ChangePreview({ approval }: { approval: ApprovalView }): React.ReactElement | null {
  const { api } = useUgglaApp();
  const intl = useIntl();
  const [preview, setPreview] = React.useState<string | null>(null);
  const forFiles = approval.changes_files;

  React.useEffect(() => {
    setPreview(null);
    if (!forFiles) {
      return;
    }
    let stopped = false;
    api
      .getApprovalPreview(approval.id)
      .then((result) => {
        if (!stopped) {
          setPreview(result.preview);
        }
      })
      .catch(() => {
        // No preview: the approval still works without one.
      });
    return () => {
      stopped = true;
    };
  }, [api, approval.id, forFiles]);

  if (preview === null) {
    return null;
  }
  return (
    <div>
      <h3 className="sub-heading">
        {intl.formatMessage({
          id: "approvals.changePreview",
          defaultMessage: "What this would change",
        })}
      </h3>
      <pre className="skills__steps" data-testid="change-preview">
        {preview}
      </pre>
    </div>
  );
}

function getEffectiveState(approval: ApprovalView): string {
  if (approval.state === "pending" && isApprovalExpired(approval)) {
    return "expired";
  }
  return approval.state;
}

function getRiskBadgeVariant(riskClass: string): BadgeVariant {
  if (isHighRiskClass(riskClass)) {
    return "danger";
  }
  return riskClass.trim().toLowerCase() === "read" ? "info" : "warning";
}

/** A request's state in everyday words; one this page does not know is shown as it came. */
function stateLabel(state: string, intl: IntlShape): string {
  switch (state.trim().toLowerCase()) {
    case "pending":
      return intl.formatMessage({
        id: "approvals.statePending",
        defaultMessage: "Waiting for you",
      });
    case "approved":
      return intl.formatMessage({ id: "approvals.stateApproved", defaultMessage: "Approved" });
    case "denied":
      return intl.formatMessage({ id: "approvals.stateDenied", defaultMessage: "Denied" });
    case "expired":
      return intl.formatMessage({ id: "approvals.stateExpired", defaultMessage: "Expired" });
    default:
      return state;
  }
}

function getStateBadgeVariant(effectiveState: string): BadgeVariant {
  const normalized = effectiveState.trim().toLowerCase();
  if (normalized === "approved") {
    return "success";
  }
  if (normalized === "denied") {
    return "danger";
  }
  if (normalized === "expired") {
    return "warning";
  }
  if (normalized === "pending") {
    return "info";
  }
  return "neutral";
}

function safeFormatTimestamp(iso: string, timeZone: string): string {
  try {
    return formatExplicitTimestamp(iso, timeZone);
  } catch {
    return iso;
  }
}

/**
 * Decision signing hook: enforces biometric confirmation on embedded Tauri surfaces,
 * builds a deterministic decision digest, and constructs the `DecideApprovalReq` payload.
 */
interface StatusMessage {
  readonly variant: "info" | "warning" | "danger";
  readonly title: string;
  readonly detail: string;
  readonly auditRef?: string;
}

export function ApprovalsView(): React.ReactElement {
  const intl = useIntl();
  const { api, timeZone, pushNotification } = useUgglaApp();

  const [approvals, setApprovals] = React.useState<readonly ApprovalView[]>([]);
  const entries = useLeaving(approvals);
  const [selectedId, setSelectedId] = React.useState<string | null>(null);
  // The request decided last. It leaves the list but stays open beside it, so that a second click
  // on the same spot does not decide the next one.
  const [decided, setDecided] = React.useState<ApprovalView | null>(null);
  const [loading, setLoading] = React.useState<boolean>(true);
  const [loadError, setLoadError] = React.useState<string | null>(null);
  // False until the list has come back once, so nothing claims it is empty before then.
  const [listed, setListed] = React.useState<boolean>(false);
  const [submittingId, setSubmittingId] = React.useState<string | null>(null);
  const [alwaysDialogOpen, setAlwaysDialogOpen] = React.useState<boolean>(false);
  const [statusBanner, setStatusBanner] = React.useState<StatusMessage | null>(null);

  const notifiedPendingRef = React.useRef<Set<string>>(new Set());
  const itemRefs = React.useRef<Array<HTMLButtonElement | null>>([]);

  const loadApprovals = React.useCallback(async (): Promise<void> => {
    setLoading(true);
    setLoadError(null);
    try {
      const items = await api.listApprovals();
      setApprovals(items);
      setListed(true);
      setSelectedId((prev) => {
        if (prev !== null && items.some((item) => item.id === prev)) {
          return prev;
        }
        const firstPending = items.find((item) => getEffectiveState(item) === "pending");
        return firstPending?.id ?? items[0]?.id ?? null;
      });

      for (const item of items) {
        if (getEffectiveState(item) === "pending" && !notifiedPendingRef.current.has(item.id)) {
          notifiedPendingRef.current.add(item.id);
          pushNotification({
            title: intl.formatMessage({
              id: "approvals.notificationPendingTitle",
              defaultMessage: "Approval required",
            }),
            detail: `${item.risk_class} · ${item.request_hash_hex}`,
            severity: item.tainted || isHighRiskClass(item.risk_class) ? "warning" : "info",
            route: "/approvals",
          });
        }
      }
    } catch (err) {
      const message =
        err instanceof Error
          ? err.message
          : intl.formatMessage({
              id: "error.genericDescription",
              defaultMessage: "An unexpected error occurred. Please try again.",
            });
      setLoadError(message);
    } finally {
      setLoading(false);
    }
  }, [api, intl, pushNotification]);

  React.useEffect(() => {
    void loadApprovals();
  }, [loadApprovals]);

  const selectedApproval = React.useMemo(
    () =>
      approvals.find((item) => item.id === selectedId) ??
      (decided?.id === selectedId ? decided : null) ??
      approvals[0] ??
      null,
    [approvals, decided, selectedId],
  );

  const pendingCount = React.useMemo(
    () => approvals.filter((item) => getEffectiveState(item) === "pending").length,
    [approvals],
  );

  const submitDecision = React.useCallback(
    async (
      approval: ApprovalView,
      approve: boolean,
      scope: ApprovalDecisionScope,
    ): Promise<void> => {
      setSubmittingId(approval.id);
      setStatusBanner(null);

      try {
        const signed = await buildSignedApprovalPayload({ approval, approve, scope });
        if (!signed.ok || signed.payload === undefined) {
          setStatusBanner({
            variant: "warning",
            title: intl.formatMessage({
              id: "approvals.signDecision",
              defaultMessage: "Sign approval decision",
            }),
            detail:
              signed.reason ??
              intl.formatMessage({
                id: "approvals.biometricCancelled",
                defaultMessage: "Decision signing was cancelled before submission.",
              }),
            auditRef: approval.request_hash_hex,
          });
          return;
        }

        const updated = await api.decideApproval(approval.id, signed.payload);
        setDecided(updated);
        setSelectedId(updated.id);
        setApprovals((prev) => prev.filter((item) => item.id !== updated.id));
        announceApprovalsChanged();
        setAlwaysDialogOpen(false);

        const decisionText = approve
          ? intl.formatMessage(
              {
                id: "approvals.decisionApprovedBanner",
                defaultMessage: "Decision recorded: approved ({scope}).",
              },
              { scope },
            )
          : intl.formatMessage({
              id: "approvals.decisionDeniedBanner",
              defaultMessage: "Decision recorded: denied.",
            });

        setStatusBanner({
          variant: "info",
          title: intl.formatMessage({
            id: "approvals.signDecision",
            defaultMessage: "Sign approval decision",
          }),
          detail: decisionText,
          auditRef: updated.request_hash_hex,
        });

        pushNotification({
          title: approve
            ? intl.formatMessage({
                id: "approvals.notificationApproved",
                defaultMessage: "Approval granted",
              })
            : intl.formatMessage({
                id: "approvals.notificationDenied",
                defaultMessage: "Approval denied",
              }),
          detail: `${updated.request_hash_hex} (${scope})`,
          severity: approve ? "info" : "warning",
          route: "/approvals",
        });
      } catch (err) {
        if (err instanceof ApiError && (err.status === 409 || err.code === "CONFLICT")) {
          await loadApprovals();
          const timestamp = safeFormatTimestamp(new Date().toISOString(), timeZone);
          setStatusBanner({
            variant: "warning",
            title: intl.formatMessage({
              id: "approvals.conflictTitle",
              defaultMessage: "Approval already decided",
            }),
            detail: intl.formatMessage(
              {
                id: "approvals.resolvedElsewhere",
                defaultMessage: "Resolved elsewhere by {actor} at {timestamp}.",
              },
              { actor: "another operator", timestamp },
            ),
            auditRef: approval.request_hash_hex,
          });
          pushNotification({
            title: intl.formatMessage({
              id: "approvals.conflictTitle",
              defaultMessage: "Approval already decided",
            }),
            detail: approval.request_hash_hex,
            severity: "warning",
            route: "/approvals",
          });
        } else {
          setStatusBanner({
            variant: "danger",
            title: intl.formatMessage({
              id: "error.genericTitle",
              defaultMessage: "Something went wrong",
            }),
            detail:
              err instanceof Error
                ? err.message
                : intl.formatMessage({
                    id: "error.genericDescription",
                    defaultMessage: "An unexpected error occurred. Please try again.",
                  }),
            auditRef: approval.request_hash_hex,
          });
        }
      } finally {
        setSubmittingId(null);
      }
    },
    [api, intl, loadApprovals, pushNotification, timeZone],
  );

  const handleListKeyDown = (
    index: number,
    event: React.KeyboardEvent<HTMLButtonElement>,
  ): void => {
    if (event.key === "ArrowDown") {
      event.preventDefault();
      const next = itemRefs.current[index + 1] ?? itemRefs.current[0];
      next?.focus();
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      const prev = itemRefs.current[index - 1] ?? itemRefs.current[approvals.length - 1];
      prev?.focus();
    }
  };

  const titleText = intl.formatMessage({
    id: "approvals.title",
    defaultMessage: "Approvals",
  });

  const pendingSummary = intl.formatMessage(
    {
      id: "approvals.pendingCount",
      defaultMessage:
        "{count, plural, =0 {No pending approvals} one {# pending approval} other {# pending approvals}}",
    },
    { count: pendingCount },
  );

  const itemBody = (item: ApprovalView): React.ReactElement => {
    const effectiveState = getEffectiveState(item);
    const normalizedOrigin = normalizeOrigin(item.origin);
    return (
      <>
        <span className="approval-item__title">
          {redactSecrets(item.summary.split("\n", 1)[0] ?? "")}
        </span>
        <span className="approval-item__meta">
          {item.bot_name
            ? intl.formatMessage(
                {
                  id: "approvals.botStepLabel",
                  defaultMessage: "{botName} · Step {stepNo}",
                },
                { botName: item.bot_name, stepNo: item.step_no },
              )
            : intl.formatMessage(
                {
                  id: "approvals.runStepLabel",
                  defaultMessage: "Run {runId} · Step {stepNo}",
                },
                { runId: item.run_id, stepNo: item.step_no },
              )}
        </span>
        <span className="approval-item__meta">
          {normalizedOrigin ??
            intl.formatMessage({
              id: "approvals.noOrigin",
              defaultMessage: "Internal workspace origin",
            })}
        </span>
        {/* In the button's name: it tells two alike requests apart. */}
        <span className="sr-only">{item.request_hash_hex}</span>
        <div className="cluster approval-item__badges">
          <Badge variant={getStateBadgeVariant(effectiveState)}>
            {stateLabel(effectiveState, intl)}
          </Badge>
          <Badge variant={getRiskBadgeVariant(item.risk_class)}>
            {intl.formatMessage(
              {
                id: "approvals.riskLevel",
                defaultMessage: "Risk level: {level}",
              },
              { level: item.risk_class },
            )}
          </Badge>
          {item.tainted ? (
            <Badge variant="taint">
              {intl.formatMessage({
                id: "approvals.taintedBadge",
                defaultMessage: "Untrusted content",
              })}
            </Badge>
          ) : null}
        </div>
      </>
    );
  };

  const nothingOpen = entries.length === 0 && selectedApproval === null;
  const selectedEffectiveState = selectedApproval ? getEffectiveState(selectedApproval) : null;
  const selectedExpired = selectedApproval ? isApprovalExpired(selectedApproval) : false;
  const selectedIsPending = selectedEffectiveState === "pending" && !selectedExpired;
  const selectedIsBusy = selectedApproval !== null && submittingId === selectedApproval.id;
  const selectedOneAtATime = selectedApproval ? isOneAtATime(selectedApproval) : false;
  const selectedHighRisk =
    selectedApproval !== null &&
    (isHighRiskClass(selectedApproval.risk_class) || selectedOneAtATime);
  const alwaysBlocked =
    selectedApproval !== null &&
    (selectedApproval.tainted ||
      selectedHighRisk ||
      !selectedApproval.allowed_scopes.includes("always"));
  const alwaysBlockedReason = alwaysBlocked
    ? intl.formatMessage({
        id: "approvals.alwaysBlockedHint",
        defaultMessage:
          "This can't be allowed for good. Uggla asks every time about spending, secrets, anything that can't be undone, and anything asked after reading untrusted content.",
      })
    : null;

  return (
    <section aria-labelledby="approvals-heading" className="work-page">
      <PageHeader
        titleId="approvals-heading"
        title={titleText}
        description={listed ? pendingSummary : undefined}
        actions={
          <Button
            variant="secondary"
            size="sm"
            onClick={() => void loadApprovals()}
            disabled={loading}
          >
            {intl.formatMessage({
              id: "approvals.refresh",
              defaultMessage: "Refresh",
            })}
          </Button>
        }
      />

      <p className="ui-field__hint keyboard-hint">
        {intl.formatMessage({
          id: "approvals.keyboardHint",
          defaultMessage: "Use arrow keys to navigate requests and Enter to inspect details.",
        })}
      </p>

      {statusBanner ? (
        <Banner variant={statusBanner.variant} title={statusBanner.title}>
          <p className="m-0">{statusBanner.detail}</p>
          {statusBanner.auditRef ? (
            <p className="audit-ref">
              {intl.formatMessage(
                {
                  id: "error.auditRefLabel",
                  defaultMessage: "Audit reference: {auditRef}",
                },
                { auditRef: statusBanner.auditRef },
              )}
            </p>
          ) : null}
        </Banner>
      ) : null}

      {loadError ? (
        <Banner
          variant="danger"
          title={intl.formatMessage({
            id: "error.genericTitle",
            defaultMessage: "Something went wrong",
          })}
          actions={
            <Button variant="secondary" size="sm" onClick={() => void loadApprovals()}>
              {intl.formatMessage({ id: "error.retry", defaultMessage: "Retry" })}
            </Button>
          }
        >
          {loadError}
        </Banner>
      ) : null}

      {loading && nothingOpen ? (
        <div className="stack" role="status">
          <span className="sr-only">
            {intl.formatMessage({ id: "common.loading", defaultMessage: "Loading..." })}
          </span>
          <Skeleton height="5rem" />
          <Skeleton height="5rem" />
        </div>
      ) : null}

      {!loading && nothingOpen && !loadError ? (
        <Card title={titleText}>
          <EmptyState
            icon={ShieldCheck}
            title={intl.formatMessage({
              id: "approvals.emptyInbox",
              defaultMessage: "No pending approval requests.",
            })}
          />
        </Card>
      ) : null}

      {!nothingOpen ? (
        <div className="approvals-grid">
          <Card
            title={intl.formatMessage({
              id: "approvals.queueTitle",
              defaultMessage: "Approval requests",
            })}
          >
            {entries.length === 0 ? (
              <p className="m-0">
                {intl.formatMessage({
                  id: "approvals.emptyInbox",
                  defaultMessage: "No pending approval requests.",
                })}
              </p>
            ) : null}
            <ul className="stack clean-list clean-list--sm">
              {entries.map(({ item, index: idx }) => {
                if (idx === null) {
                  return (
                    <li key={item.id} className="approval-leaving" aria-hidden="true">
                      <div>
                        <div className="ui-card approval-item">{itemBody(item)}</div>
                      </div>
                    </li>
                  );
                }
                const isSelected = selectedApproval?.id === item.id;
                return (
                  <li key={item.id}>
                    <button
                      ref={(el) => {
                        itemRefs.current[idx] = el;
                      }}
                      type="button"
                      aria-pressed={isSelected}
                      onClick={() => {
                        setSelectedId(item.id);
                      }}
                      onKeyDown={(e) => {
                        handleListKeyDown(idx, e);
                      }}
                      className="ui-card approval-item"
                    >
                      {itemBody(item)}
                    </button>
                  </li>
                );
              })}
            </ul>
          </Card>

          {selectedApproval ? (
            <Card
              title={intl.formatMessage({
                id: "approvals.detailTitle",
                defaultMessage: "Request inspection",
              })}
              description={intl.formatMessage(
                {
                  id: "approvals.runStepLabel",
                  defaultMessage: "Run {runId} · Step {stepNo}",
                },
                { runId: selectedApproval.run_id, stepNo: selectedApproval.step_no },
              )}
              headerActions={
                <div className="cluster">
                  <Badge
                    variant={getStateBadgeVariant(selectedEffectiveState ?? selectedApproval.state)}
                  >
                    {stateLabel(selectedEffectiveState ?? selectedApproval.state, intl)}
                  </Badge>
                  <Badge variant={getRiskBadgeVariant(selectedApproval.risk_class)}>
                    {intl.formatMessage(
                      {
                        id: "approvals.riskLevel",
                        defaultMessage: "Risk level: {level}",
                      },
                      { level: selectedApproval.risk_class },
                    )}
                  </Badge>
                  {selectedApproval.tainted ? (
                    <Badge variant="taint">
                      {intl.formatMessage({
                        id: "approvals.taintedBadge",
                        defaultMessage: "Untrusted content",
                      })}
                    </Badge>
                  ) : null}
                </div>
              }
            >
              <div className="stack">
                {selectedApproval.tainted ? (
                  <Banner
                    variant="warning"
                    title={intl.formatMessage({
                      id: "approvals.taintedBadge",
                      defaultMessage: "Untrusted content",
                    })}
                  >
                    {intl.formatMessage({
                      id: "approvals.taintedWarning",
                      defaultMessage:
                        "This request originated from untrusted or external content. Inspect carefully before approving.",
                    })}
                  </Banner>
                ) : null}

                {selectedExpired ? (
                  <Banner variant="warning">
                    {intl.formatMessage({
                      id: "approvals.expired",
                      defaultMessage: "This approval request has expired.",
                    })}
                  </Banner>
                ) : null}

                <div>
                  <h3 className="sub-heading">
                    {intl.formatMessage({
                      id: "approvals.actionSummaryLabel",
                      defaultMessage: "Action summary",
                    })}
                  </h3>
                  <SafeMarkdown
                    content={selectedApproval.summary}
                    ariaLabel={intl.formatMessage({
                      id: "approvals.actionSummaryLabel",
                      defaultMessage: "Action summary",
                    })}
                  />
                </div>

                <ChangePreview approval={selectedApproval} />

                <dl className="kv-grid">
                  {selectedApproval.bot_name ? (
                    <>
                      <dt>
                        {intl.formatMessage({ id: "approvals.botLabel", defaultMessage: "Bot" })}
                      </dt>
                      <dd>{selectedApproval.bot_name}</dd>
                    </>
                  ) : null}

                  <dt>
                    {intl.formatMessage({
                      id: "approvals.originLabel",
                      defaultMessage: "Where",
                    })}
                  </dt>
                  <dd className="break-all">
                    {normalizeOrigin(selectedApproval.origin) ??
                      intl.formatMessage({
                        id: "approvals.noOrigin",
                        defaultMessage: "Internal workspace origin",
                      })}
                  </dd>

                  <dt>
                    {intl.formatMessage({
                      id: "approvals.requestHashLabel",
                      defaultMessage: "Request code",
                    })}
                  </dt>
                  <dd className="mono-break">{selectedApproval.request_hash_hex}</dd>

                  <dt>
                    {intl.formatMessage({
                      id: "approvals.expiryLabel",
                      defaultMessage: "Expiry",
                    })}
                  </dt>
                  <dd>
                    {intl.formatMessage(
                      {
                        id: "approvals.expiresAt",
                        defaultMessage: "Expires at {timestamp}",
                      },
                      {
                        timestamp: safeFormatTimestamp(selectedApproval.expires_at, timeZone),
                      },
                    )}
                  </dd>
                </dl>

                {alwaysBlockedReason ? (
                  <p className="ui-field__hint" role="note">
                    {alwaysBlockedReason}
                  </p>
                ) : null}

                <div className="cluster approval-actions">
                  <Button
                    variant="primary"
                    disabled={!selectedIsPending || selectedIsBusy}
                    onClick={() => {
                      void submitDecision(selectedApproval, true, "once");
                    }}
                  >
                    {intl.formatMessage({
                      id: "approvals.approveOnce",
                      defaultMessage: "Approve once",
                    })}
                  </Button>
                  {selectedOneAtATime ? null : (
                    <Button
                      variant="secondary"
                      disabled={!selectedIsPending || selectedIsBusy}
                      onClick={() => {
                        void submitDecision(selectedApproval, true, "run");
                      }}
                    >
                      {intl.formatMessage({
                        id: "approvals.approveThisRun",
                        defaultMessage: "Approve for this run",
                      })}
                    </Button>
                  )}
                  <Button
                    variant="secondary"
                    disabled={!selectedIsPending || selectedIsBusy || alwaysBlocked}
                    onClick={() => {
                      setAlwaysDialogOpen(true);
                    }}
                  >
                    {intl.formatMessage({
                      id: "approvals.approveAlways",
                      defaultMessage: "Always approve",
                    })}
                  </Button>
                  <Button
                    variant="danger"
                    disabled={!selectedIsPending || selectedIsBusy}
                    onClick={() => {
                      void submitDecision(selectedApproval, false, "once");
                    }}
                  >
                    {intl.formatMessage({
                      id: "approvals.deny",
                      defaultMessage: "Deny",
                    })}
                  </Button>
                </div>
              </div>

              <ConfirmDialog
                open={alwaysDialogOpen}
                onOpenChange={setAlwaysDialogOpen}
                title={intl.formatMessage({
                  id: "approvals.alwaysDialogTitle",
                  defaultMessage: "Create persistent approval rule?",
                })}
                description={intl.formatMessage({
                  id: "approvals.alwaysDialogDescription",
                  defaultMessage:
                    "Approving always creates a persistent policy rule: for 30 days this bot may use this one tool, at this address, without asking. It still asks after reading untrusted content. You can remove the rule on this page.",
                })}
                confirmLabel={intl.formatMessage({
                  id: "approvals.confirmAlwaysApprove",
                  defaultMessage: "Confirm always approve",
                })}
                cancelLabel={intl.formatMessage({
                  id: "common.cancel",
                  defaultMessage: "Cancel",
                })}
                confirmVariant="danger"
                isConfirming={selectedIsBusy}
                onConfirm={() => submitDecision(selectedApproval, true, "always")}
              />
            </Card>
          ) : null}
        </div>
      ) : null}

      <StandingRules refreshKey={statusBanner} />
    </section>
  );
}
