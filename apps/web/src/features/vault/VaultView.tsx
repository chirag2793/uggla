import * as React from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { KeyRound, ShieldCheck } from "lucide-react";
import { FormattedMessage, useIntl } from "react-intl";
import type {
  ApprovalView,
  PutSecretReq,
  SecretGrantRecord,
  SecretMetadataRecord,
} from "../../api/types";
import { EmptyState } from "../../components/EmptyState";
import {
  AppLink,
  Badge,
  Banner,
  Button,
  Card,
  ConfirmDialog,
  Input,
  Select,
  Skeleton,
  type SelectOption,
  Switch,
} from "../../components/ui";
import { formatExplicitTimestamp } from "../../i18n";
import { useUgglaApp } from "../../state/sessionStore";

interface TrackedSecretGrant {
  readonly grant: SecretGrantRecord;
  readonly secretHandle: string;
  readonly botName: string;
}

interface PendingRevocation {
  readonly secretId: string;
  readonly grantId: string;
  readonly secretHandle: string;
  readonly botLabel: string;
}

function isPendingSecretFillApproval(approval: ApprovalView): boolean {
  if (approval.state !== "pending") {
    return false;
  }
  const risk = approval.risk_class.toLowerCase();
  const summary = approval.summary.toLowerCase();
  return (
    risk === "secret_use" ||
    risk.includes("secret") ||
    summary.includes("secret_use") ||
    summary.includes("secret fill")
  );
}

export function VaultView(): React.ReactElement {
  const { api, timeZone } = useUgglaApp();
  const intl = useIntl();
  const queryClient = useQueryClient();

  const secretsQuery = useQuery({
    queryKey: ["vault", "secrets"],
    queryFn: () => api.listSecrets(),
  });

  const botsQuery = useQuery({
    queryKey: ["bots", "list"],
    queryFn: () => api.listBots(),
  });

  const approvalsQuery = useQuery({
    queryKey: ["approvals", "list"],
    queryFn: () => api.listApprovals(),
  });

  // Uncontrolled write-only ref so secret plaintext is never stored in React state.
  const secretValueRef = React.useRef<HTMLInputElement>(null);

  const [handleInput, setHandleInput] = React.useState<string>("");
  const [kindInput, setKindInput] = React.useState<string>("bearer_token");
  const [originPatternInput, setOriginPatternInput] = React.useState<string>("");
  const [formError, setFormError] = React.useState<string | null>(null);
  const [statusBanner, setStatusBanner] = React.useState<string | null>(null);

  const [selectedBotBySecret, setSelectedBotBySecret] = React.useState<
    Readonly<Record<string, string>>
  >({});
  const [manualBotIdBySecret, setManualBotIdBySecret] = React.useState<
    Readonly<Record<string, string>>
  >({});
  const [anyFieldBySecret, setAnyFieldBySecret] = React.useState<Record<string, boolean>>({});
  const [trackedGrants, setTrackedGrants] = React.useState<readonly TrackedSecretGrant[]>([]);
  const [pendingRevocation, setPendingRevocation] = React.useState<PendingRevocation | null>(null);

  const putSecretMutation = useMutation({
    mutationFn: (req: PutSecretReq) => api.putSecret(req),
    onSuccess: async (created) => {
      setHandleInput("");
      setOriginPatternInput("");
      setFormError(null);
      setStatusBanner(
        intl.formatMessage(
          {
            id: "vault.secretStoredBanner",
            defaultMessage:
              "Secret handle {handle} stored securely. Value is write-only and never retained in UI memory.",
          },
          { handle: created.handle },
        ),
      );
      await queryClient.invalidateQueries({ queryKey: ["vault", "secrets"] });
    },
    onError: (err: unknown) => {
      const msg = err instanceof Error ? err.message : "Failed to store secret.";
      setFormError(msg);
    },
  });

  const grantSecretMutation = useMutation({
    mutationFn: (vars: {
      secret: SecretMetadataRecord;
      botId: string;
      botName: string;
      anyField: boolean;
    }) => api.grantSecret(vars.secret.id, { bot_id: vars.botId, any_field: vars.anyField }),
    onSuccess: (grant, vars) => {
      setTrackedGrants((prev) => [
        {
          grant,
          secretHandle: vars.secret.handle,
          botName: vars.botName,
        },
        ...prev,
      ]);
      setFormError(null);
      setStatusBanner(
        intl.formatMessage(
          {
            id: "vault.grantCreatedBanner",
            defaultMessage: "Granted {handle} to {botName} (grant ID: {grantId}).",
          },
          {
            handle: vars.secret.handle,
            botName: vars.botName,
            grantId: grant.id,
          },
        ),
      );
    },
    onError: (err: unknown) => {
      const msg = err instanceof Error ? err.message : "Failed to grant secret access.";
      setFormError(msg);
    },
  });

  const revokeGrantMutation = useMutation({
    mutationFn: (target: PendingRevocation) =>
      api.revokeSecretGrant(target.secretId, target.grantId),
    onSuccess: (_data, target) => {
      setTrackedGrants((prev) => prev.filter((entry) => entry.grant.id !== target.grantId));
      setPendingRevocation(null);
      setStatusBanner(
        intl.formatMessage(
          {
            id: "vault.grantRevokedAuditBanner",
            defaultMessage:
              "Secret grant revoked and audited for {handle} ({botLabel}, grant ID: {grantId}).",
          },
          {
            handle: target.secretHandle,
            botLabel: target.botLabel,
            grantId: target.grantId,
          },
        ),
      );
    },
    onError: (err: unknown) => {
      setPendingRevocation(null);
      const msg = err instanceof Error ? err.message : "Failed to revoke secret grant.";
      setFormError(msg);
    },
  });

  const handlePutSecretSubmit = (event: React.SyntheticEvent<HTMLFormElement>): void => {
    event.preventDefault();
    const rawValue = secretValueRef.current?.value ?? "";
    // Clear the write-only DOM input synchronously before submitting.
    if (secretValueRef.current) {
      secretValueRef.current.value = "";
    }

    const handle = handleInput.trim();
    const kind = kindInput.trim();
    const originPattern = originPatternInput.trim();

    if (handle.length === 0 || originPattern.length === 0 || rawValue.length === 0) {
      setFormError(
        intl.formatMessage({
          id: "vault.validationMissingFields",
          defaultMessage: "Secret handle, allowed origin pattern, and secret value are required.",
        }),
      );
      return;
    }

    const req: PutSecretReq = {
      handle,
      origin_pattern: originPattern,
      value: rawValue,
      ...(kind.length > 0 ? { kind } : {}),
    };

    putSecretMutation.mutate(req);
  };

  const bots = botsQuery.data ?? [];
  const botOptions: SelectOption[] = bots.map((bot) => ({
    value: bot.id,
    label: bot.name,
  }));

  const pendingFillApprovals = (approvalsQuery.data ?? []).filter(isPendingSecretFillApproval);
  const secrets = secretsQuery.data ?? [];
  const loadError = secretsQuery.error;
  // The banner says why nothing is listed; "nothing stored" would be a second, wrong answer.
  const failedWithNothing = Boolean(loadError) && secrets.length === 0;

  return (
    <section className="stack" aria-labelledby="vault-page-title">
      <header className="stack">
        <h1 id="vault-page-title">
          <FormattedMessage id="vault.title" defaultMessage="Vault" />
        </h1>
        <Banner variant="info" role="status">
          <FormattedMessage
            id="vault.neverShownNotice"
            defaultMessage="Secret values are stored server-side and are never displayed in the web UI."
          />
        </Banner>
      </header>

      {pendingFillApprovals.length > 0 ? (
        <Banner
          variant="control"
          role="status"
          title={intl.formatMessage({
            id: "vault.fillApprovalRequired",
            defaultMessage: "Credential fill requires explicit approval.",
          })}
          actions={
            <Button asChild variant="secondary" size="sm">
              <AppLink to="/approvals">
                <FormattedMessage
                  id="vault.reviewFillApprovals"
                  defaultMessage="Review fill approvals"
                />
              </AppLink>
            </Button>
          }
        >
          <div className="stack">
            {pendingFillApprovals.map((approval) => (
              <p key={approval.id}>
                {approval.summary} (
                {formatExplicitTimestamp(approval.expires_at, timeZone, intl.locale)})
              </p>
            ))}
          </div>
        </Banner>
      ) : null}

      {statusBanner ? (
        <Banner variant="info" role="status">
          {statusBanner}
        </Banner>
      ) : null}

      {formError ? (
        <Banner variant="danger" role="alert">
          {formError}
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

      <Card
        as="section"
        title={intl.formatMessage({
          id: "vault.addSecretTitle",
          defaultMessage: "Store secret handle",
        })}
        description={intl.formatMessage({
          id: "vault.secretHandleDescription",
          defaultMessage: "Opaque reference used by bots without exposing plaintext secret values.",
        })}
      >
        <form onSubmit={handlePutSecretSubmit} className="stack">
          <div className="work-form-grid">
            <Input
              label={intl.formatMessage({
                id: "vault.handleInputLabel",
                defaultMessage: "Secret handle",
              })}
              value={handleInput}
              onChange={(e) => {
                setHandleInput(e.target.value);
              }}
              placeholder="vault:prod-github-pat"
              required
            />
            <Input
              label={intl.formatMessage({
                id: "vault.kindInputLabel",
                defaultMessage: "Secret kind",
              })}
              value={kindInput}
              onChange={(e) => {
                setKindInput(e.target.value);
              }}
              placeholder="bearer_token"
            />
            <Input
              label={intl.formatMessage({
                id: "vault.originPatternLabel",
                defaultMessage: "Allowed origin pattern",
              })}
              value={originPatternInput}
              onChange={(e) => {
                setOriginPatternInput(e.target.value);
              }}
              placeholder="https://api.github.com/*"
              required
            />
            <Input
              ref={secretValueRef}
              label={intl.formatMessage({
                id: "vault.secretValueWriteOnlyLabel",
                defaultMessage: "Secret value (write-only)",
              })}
              type="password"
              autoComplete="new-password"
              hint={intl.formatMessage({
                id: "vault.secretValueWriteOnlyHint",
                defaultMessage:
                  "Cleared immediately upon submission and never readable after storage.",
              })}
              required
            />
          </div>
          <div>
            <Button type="submit" variant="primary" disabled={putSecretMutation.isPending}>
              <KeyRound size={14} aria-hidden="true" />
              <FormattedMessage id="vault.storeSecret" defaultMessage="Store secret" />
            </Button>
          </div>
        </form>
      </Card>

      <Card
        as="section"
        title={intl.formatMessage({
          id: "vault.handlesTitle",
          defaultMessage: "Secret handles",
        })}
      >
        {secretsQuery.isLoading ? (
          <div className="stack" role="status">
            <span className="sr-only">
              <FormattedMessage id="common.loading" defaultMessage="Loading..." />
            </span>
            <Skeleton height="5rem" />
            <Skeleton height="5rem" />
          </div>
        ) : failedWithNothing ? null : secrets.length === 0 ? (
          <EmptyState
            icon={KeyRound}
            title={intl.formatMessage({
              id: "vault.emptyTitle",
              defaultMessage: "No secret handles yet",
            })}
          >
            <FormattedMessage
              id="vault.emptyHandles"
              defaultMessage="No secret handles stored yet."
            />
          </EmptyState>
        ) : (
          <div className="stack">
            {secrets.map((secret) => {
              const selectedBotId = selectedBotBySecret[secret.id] ?? "";
              const manualBotId = manualBotIdBySecret[secret.id] ?? "";
              const effectiveBotId = botOptions.length > 0 ? selectedBotId : manualBotId.trim();
              const matchedBot = bots.find((b) => b.id === effectiveBotId);

              return (
                <article key={secret.id} className="ui-card">
                  <div className="ui-card__header">
                    <div>
                      <h3 className="ui-card__title">{secret.handle}</h3>
                      <p className="ui-card__description">
                        <FormattedMessage
                          id="vault.createdAtLabel"
                          defaultMessage="Created at {timestamp}"
                          values={{
                            timestamp: formatExplicitTimestamp(
                              secret.created_at,
                              timeZone,
                              intl.locale,
                            ),
                          }}
                        />
                      </p>
                    </div>
                    <Badge variant="info">{secret.kind}</Badge>
                  </div>

                  <div className="stack">
                    <div className="cluster">
                      <span>
                        <FormattedMessage
                          id="vault.originLabel"
                          defaultMessage="Origin pattern: {origin}"
                          values={{ origin: secret.origin_pattern }}
                        />
                      </span>
                      <span>
                        <FormattedMessage
                          id="vault.keyIdLabel"
                          defaultMessage="Key ID: {keyId}"
                          values={{ keyId: secret.key_id }}
                        />
                      </span>
                    </div>

                    <div className="field-row">
                      <div className="field-row__main">
                        {botOptions.length > 0 ? (
                          <Select
                            label={intl.formatMessage({
                              id: "vault.targetBotLabel",
                              defaultMessage: "Target bot",
                            })}
                            options={botOptions}
                            value={selectedBotId}
                            onValueChange={(nextBotId) => {
                              setSelectedBotBySecret((prev) => ({
                                ...prev,
                                [secret.id]: nextBotId,
                              }));
                            }}
                          />
                        ) : (
                          <Input
                            label={intl.formatMessage({
                              id: "vault.targetBotIdLabel",
                              defaultMessage: "Target bot ID",
                            })}
                            value={manualBotId}
                            onChange={(e) => {
                              const val = e.target.value;
                              setManualBotIdBySecret((prev) => ({
                                ...prev,
                                [secret.id]: val,
                              }));
                            }}
                            placeholder="UUID"
                          />
                        )}
                      </div>
                      <Button
                        variant="secondary"
                        disabled={effectiveBotId.length === 0 || grantSecretMutation.isPending}
                        onClick={() => {
                          if (effectiveBotId.length === 0) {
                            return;
                          }
                          grantSecretMutation.mutate({
                            secret,
                            botId: effectiveBotId,
                            botName: matchedBot?.name ?? effectiveBotId,
                            anyField: anyFieldBySecret[secret.id] ?? false,
                          });
                        }}
                      >
                        <ShieldCheck size={14} aria-hidden="true" />
                        <FormattedMessage id="vault.grantAccess" defaultMessage="Grant access" />
                      </Button>
                    </div>
                    <Switch
                      label={intl.formatMessage({
                        id: "vault.anyField",
                        defaultMessage: "Also in fields that show what is typed",
                      })}
                      checked={anyFieldBySecret[secret.id] ?? false}
                      onCheckedChange={(on) => {
                        setAnyFieldBySecret((prev) => ({ ...prev, [secret.id]: on }));
                      }}
                    />
                    <p className="ui-field__hint">
                      <FormattedMessage
                        id="vault.anyFieldAbout"
                        defaultMessage="Off, the bot can only type this into password fields. Turn it on for a user name or a code."
                      />
                    </p>
                  </div>
                </article>
              );
            })}
          </div>
        )}
      </Card>

      <Card
        as="section"
        title={intl.formatMessage({
          id: "vault.grantsTitle",
          defaultMessage: "Access grants",
        })}
      >
        {trackedGrants.length === 0 ? (
          <p>
            <FormattedMessage
              id="vault.noSessionGrants"
              defaultMessage="No active grants issued in this session. Grant a handle above to issue and manage bot access."
            />
          </p>
        ) : (
          <div className="stack">
            {trackedGrants.map(({ grant, secretHandle, botName }) => (
              <div key={grant.id} className="ui-switch-row">
                <div>
                  <strong>{secretHandle}</strong> — {botName} ({grant.id})
                  <p className="ui-field__hint">
                    {formatExplicitTimestamp(grant.created_at, timeZone, intl.locale)}
                  </p>
                </div>
                <Button
                  variant="danger"
                  size="sm"
                  onClick={() => {
                    setPendingRevocation({
                      secretId: grant.secret_id,
                      grantId: grant.id,
                      secretHandle,
                      botLabel: botName,
                    });
                  }}
                >
                  <FormattedMessage id="vault.revokeAccess" defaultMessage="Revoke access" />
                </Button>
              </div>
            ))}
          </div>
        )}
      </Card>

      <ConfirmDialog
        open={pendingRevocation !== null}
        onOpenChange={(open) => {
          if (!open) {
            setPendingRevocation(null);
          }
        }}
        title={intl.formatMessage({
          id: "vault.confirmRevokeTitle",
          defaultMessage: "Revoke secret access grant?",
        })}
        description={
          pendingRevocation
            ? intl.formatMessage(
                {
                  id: "vault.confirmRevokeDescription",
                  defaultMessage:
                    "Revoke access to {handle} for {botLabel} (grant {grantId})? This action is recorded in the audit log.",
                },
                {
                  handle: pendingRevocation.secretHandle,
                  botLabel: pendingRevocation.botLabel,
                  grantId: pendingRevocation.grantId,
                },
              )
            : ""
        }
        confirmVariant="danger"
        isConfirming={revokeGrantMutation.isPending}
        onConfirm={() => {
          if (pendingRevocation) {
            revokeGrantMutation.mutate(pendingRevocation);
          }
        }}
      />
    </section>
  );
}
