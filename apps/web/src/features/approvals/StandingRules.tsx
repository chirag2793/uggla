import * as React from "react";
import { FormattedMessage, useIntl } from "react-intl";
import type { PolicyRuleView } from "../../api/types";
import { Banner, Button, Card } from "../../components/ui";
import { formatExplicitTimestamp } from "../../i18n";
import { useUgglaApp } from "../../state/sessionStore";

export interface StandingRulesProps {
  /** Changes after a decision, which may have made a rule. */
  readonly refreshKey: unknown;
}

/** What "always approve" allowed, and a way to take each back. */
export function StandingRules({ refreshKey }: StandingRulesProps): React.ReactElement | null {
  const intl = useIntl();
  const { api, timeZone } = useUgglaApp();
  const [rules, setRules] = React.useState<readonly PolicyRuleView[]>([]);
  const [failed, setFailed] = React.useState<string | null>(null);
  const [busyId, setBusyId] = React.useState<string | null>(null);

  React.useEffect(() => {
    let stopped = false;
    api
      .listPolicyRules()
      .then((found) => {
        if (!stopped) {
          setRules(found.filter((rule) => rule.effect === "allow"));
          setFailed(null);
        }
      })
      .catch((err: unknown) => {
        if (!stopped) {
          setFailed(err instanceof Error ? err.message : String(err));
        }
      });
    return () => {
      stopped = true;
    };
  }, [api, refreshKey]);

  const remove = async (id: string): Promise<void> => {
    setBusyId(id);
    try {
      await api.deletePolicyRule(id);
      setRules((prev) => prev.filter((rule) => rule.id !== id));
      setFailed(null);
    } catch (err: unknown) {
      setFailed(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyId(null);
    }
  };

  if (rules.length === 0 && failed === null) {
    return null;
  }
  return (
    <Card
      title={intl.formatMessage({ id: "approvals.rulesTitle", defaultMessage: "Always allowed" })}
      description={intl.formatMessage({
        id: "approvals.rulesDescription",
        defaultMessage: "What bots may do without asking. Remove a rule and the bot asks again.",
      })}
    >
      {failed !== null ? (
        <Banner variant="danger">
          <FormattedMessage
            id="approvals.rulesFailed"
            defaultMessage="The rules could not be loaded or changed: {reason}"
            values={{ reason: failed }}
          />
        </Banner>
      ) : null}
      <ul className="stack clean-list clean-list--sm">
        {rules.map((rule) => (
          <li key={rule.id} className="cluster row-between">
            <div>
              <div className="mono-break">{rule.tool_glob}</div>
              <div className="ui-field__hint">
                {[
                  rule.bot_name ??
                    intl.formatMessage({
                      id: "approvals.rulesEveryBot",
                      defaultMessage: "Every bot",
                    }),
                  rule.risk_class,
                  rule.origin_matcher,
                  rule.expires_at === null
                    ? null
                    : intl.formatMessage(
                        {
                          id: "approvals.rulesUntil",
                          defaultMessage: "until {timestamp}",
                        },
                        { timestamp: formatExplicitTimestamp(rule.expires_at, timeZone) },
                      ),
                ]
                  .filter((part) => part !== null)
                  .join(" · ")}
              </div>
            </div>
            <Button
              size="sm"
              variant="secondary"
              disabled={busyId !== null}
              aria-label={intl.formatMessage(
                { id: "approvals.rulesRemoveLabel", defaultMessage: "Remove the rule for {tool}" },
                { tool: rule.tool_glob },
              )}
              onClick={() => void remove(rule.id)}
            >
              <FormattedMessage id="approvals.rulesRemove" defaultMessage="Remove" />
            </Button>
          </li>
        ))}
      </ul>
    </Card>
  );
}
