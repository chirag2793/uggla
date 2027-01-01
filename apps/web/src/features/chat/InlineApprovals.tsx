import * as React from "react";
import { FormattedMessage, useIntl } from "react-intl";
import { SafeMarkdown } from "../../components/SafeMarkdown";
import { Badge, Banner, Button } from "../../components/ui";
import type { ApprovalView } from "../../api/types";
import { useLeaving } from "../../components/useLeaving";
import { announceApprovalsChanged } from "../../state/approvalsChanged";
import { formatExplicitTimestamp } from "../../i18n";
import { useUgglaApp } from "../../state/sessionStore";
import {
  buildSignedApprovalPayload,
  isHighRiskClass,
  isOneAtATime,
  normalizeOrigin,
} from "../approvals/decision";
import { usePendingApprovals } from "../approvals/usePendingApprovals";

const POLL_MS = 4_000;

type Outcome = { readonly kind: "recorded" | "denied" | "failed"; readonly detail: string };

export interface InlineApprovalsProps {
  readonly sessionId: string;
  /** Changes when a run changes state, to look for new approvals at once. */
  readonly refreshKey: string;
  /** Runs working for this conversation elsewhere, such as background tasks. */
  readonly extraRunIds?: readonly string[];
}

/** Pending approvals for the open conversation. "Always" stays in the inbox (FR-009). */
export function InlineApprovals({
  sessionId,
  refreshKey,
  extraRunIds = [],
}: InlineApprovalsProps): React.ReactElement | null {
  const intl = useIntl();
  const { api, timeZone } = useUgglaApp();
  const { pending } = usePendingApprovals(POLL_MS, refreshKey);
  const [runSessions, setRunSessions] = React.useState<ReadonlyMap<string, string>>(new Map());
  const [busyId, setBusyId] = React.useState<string | null>(null);
  const [outcome, setOutcome] = React.useState<Outcome | null>(null);
  // A decided card slides away, also when the list no longer has it.
  const [leaving, setLeaving] = React.useState<ReadonlySet<string>>(new Set());

  React.useEffect(() => {
    setOutcome(null);
  }, [sessionId]);

  React.useEffect(() => {
    const unknown = [...new Set(pending.map((a) => a.run_id))].filter((id) => !runSessions.has(id));
    if (unknown.length === 0) {
      return;
    }
    let cancelled = false;
    void Promise.allSettled(unknown.map((id) => api.getRun(id))).then((results) => {
      const found = results.flatMap((r, i) =>
        r.status === "fulfilled" ? [[unknown[i] ?? "", r.value.session_id] as const] : [],
      );
      if (!cancelled && found.length > 0) {
        setRunSessions((prev) => new Map([...prev, ...found]));
      }
    });
    return () => {
      cancelled = true;
    };
  }, [api, pending, runSessions]);

  const decide = async (approval: ApprovalView, approve: boolean, scope: "once" | "run") => {
    setBusyId(approval.id);
    setOutcome(null);
    try {
      const signed = await buildSignedApprovalPayload({ approval, approve, scope });
      if (!signed.ok || signed.payload === undefined) {
        setOutcome({ kind: "failed", detail: signed.reason ?? approval.request_hash_hex });
        return;
      }
      const updated = await api.decideApproval(approval.id, signed.payload);
      setOutcome({ kind: approve ? "recorded" : "denied", detail: updated.request_hash_hex });
      setLeaving((prev) => new Set(prev).add(approval.id));
    } catch (err: unknown) {
      setOutcome({ kind: "failed", detail: err instanceof Error ? err.message : String(err) });
    } finally {
      announceApprovalsChanged();
      setBusyId(null);
    }
  };

  const mine = useLeaving(pending)
    .filter(({ item, index }) => index !== null || leaving.has(item.id))
    .map(({ item }) => item)
    .filter((a) => runSessions.get(a.run_id) === sessionId || extraRunIds.includes(a.run_id));

  return (
    <>
      {outcome ? (
        <Banner variant={outcome.kind === "failed" ? "danger" : "info"} role="status">
          {outcome.kind === "denied" ? (
            <FormattedMessage
              id="chat.approvalDenied"
              defaultMessage="Denied. Nothing was done. Reference {auditRef}"
              values={{ auditRef: outcome.detail }}
            />
          ) : outcome.kind === "recorded" ? (
            <FormattedMessage
              id="chat.approvalRecorded"
              defaultMessage="Approved. Reference {auditRef}"
              values={{ auditRef: outcome.detail }}
            />
          ) : (
            <FormattedMessage
              id="chat.approvalFailed"
              defaultMessage="Decision not recorded: {reason}"
              values={{ reason: outcome.detail }}
            />
          )}
        </Banner>
      ) : null}
      {mine.length > 0 ? (
        <section
          className="chat-approvals"
          aria-label={intl.formatMessage({
            id: "chat.approvalsRegion",
            defaultMessage: "Waiting for your approval",
          })}
        >
          {mine.map((approval) => {
            const origin = normalizeOrigin(approval.origin);
            return (
              <article
                key={approval.id}
                className="chat-approval stack"
                data-leaving={leaving.has(approval.id)}
              >
                <div className="cluster">
                  <Badge variant={isHighRiskClass(approval.risk_class) ? "danger" : "warning"}>
                    <FormattedMessage
                      id="chat.approvalRisk"
                      defaultMessage="Risk: {level}"
                      values={{ level: approval.risk_class }}
                    />
                  </Badge>
                  {approval.tainted ? (
                    <Badge variant="taint">
                      <FormattedMessage
                        id="approvals.taintedBadge"
                        defaultMessage="Untrusted content"
                      />
                    </Badge>
                  ) : null}
                </div>
                <SafeMarkdown content={approval.summary} />
                <small>
                  {origin ? `${origin} · ` : ""}
                  <FormattedMessage
                    id="chat.approvalExpires"
                    defaultMessage="Expires {expiresAt}"
                    values={{ expiresAt: formatExplicitTimestamp(approval.expires_at, timeZone) }}
                  />
                </small>
                <div className="cluster">
                  <Button
                    size="sm"
                    variant="primary"
                    disabled={busyId !== null || leaving.has(approval.id)}
                    onClick={() => void decide(approval, true, "once")}
                  >
                    <FormattedMessage id="chat.approveOnce" defaultMessage="Approve once" />
                  </Button>
                  {isOneAtATime(approval) ? (
                    <span className="inline-approval__note">
                      <FormattedMessage
                        id="chat.approveOneFile"
                        defaultMessage="Replacing or deleting your files is approved one at a time."
                      />
                    </span>
                  ) : (
                    <Button
                      size="sm"
                      variant="ghost"
                      disabled={busyId !== null || leaving.has(approval.id)}
                      onClick={() => void decide(approval, true, "run")}
                    >
                      <FormattedMessage
                        id="chat.approveRun"
                        defaultMessage="Approve for this run"
                      />
                    </Button>
                  )}
                  <Button
                    size="sm"
                    variant="secondary"
                    disabled={busyId !== null || leaving.has(approval.id)}
                    onClick={() => void decide(approval, false, "once")}
                  >
                    <FormattedMessage id="chat.deny" defaultMessage="Deny" />
                  </Button>
                </div>
              </article>
            );
          })}
        </section>
      ) : null}
    </>
  );
}
