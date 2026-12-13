import * as React from "react";
import { OAuthSetupGuide } from "../coworker/OAuthSetupGuide";
import * as DialogPrimitive from "@radix-ui/react-dialog";
import { useMutation, useQuery } from "@tanstack/react-query";
import { Plug, Search, ShieldAlert, X } from "lucide-react";
import { FormattedMessage, useIntl } from "react-intl";
import type {
  ConnectorGrantView,
  ConnectorInstallState,
  ConnectorListingView,
  ConnectorReviewStatus,
  ConnectorTrust,
} from "../../api/types";
import {
  Badge,
  type BadgeVariant,
  Banner,
  Button,
  ConfirmDialog,
  type EnterprisePolicyLock,
  Input,
  PolicyLockIndicator,
  Select,
  type SelectOption,
  Skeleton,
  Switch,
} from "../../components/ui";
import { formatExplicitTimestamp } from "../../i18n";
import { useUgglaApp } from "../../state/sessionStore";
import { AddServerDialog } from "./AddServerDialog";
import {
  CONNECTOR_CATEGORIES,
  type ConnectorCategory,
  type ConnectorInfo,
  ConnectorLogo,
  connectorInfo,
} from "./catalog";

interface TrackedConnectorGrant {
  readonly grant: ConnectorGrantView;
  readonly connectorId: string;
  readonly botName: string;
}

interface PendingConnectorRevocation {
  readonly connectorRecordId: string;
  readonly connectorId: string;
  readonly grantId: string;
  readonly botLabel: string;
}

function badgeVariantForTrust(trust: ConnectorTrust): BadgeVariant {
  return trust === "verified" ? "success" : "warning";
}

function badgeVariantForReviewStatus(status: ConnectorReviewStatus): BadgeVariant {
  switch (status) {
    case "verified":
      return "success";
    case "in_review":
      return "info";
    case "unreviewed":
      return "warning";
    case "rejected":
    case "revoked":
      return "danger";
  }
}

function badgeVariantForInstallState(state: ConnectorInstallState): BadgeVariant {
  switch (state) {
    case "connected":
      return "success";
    case "installed":
      return "info";
    case "needs_reauth":
      return "warning";
    case "disabled":
      return "neutral";
  }
}

export function ConnectorsView(): React.ReactElement {
  const { api, policyLock, timeZone, session } = useUgglaApp();
  const intl = useIntl();

  const connectorsQuery = useQuery({
    queryKey: ["connectors", "catalog"],
    queryFn: () => api.listConnectors(),
  });

  const botsQuery = useQuery({
    queryKey: ["bots", "list"],
    queryFn: () => api.listBots(),
  });

  const [query, setQuery] = React.useState("");
  const [category, setCategory] = React.useState<ConnectorCategory | "all">("all");
  const [connectedOnly, setConnectedOnly] = React.useState(false);
  const [openId, setOpenId] = React.useState<string | null>(null);
  const [selectedBotId, setSelectedBotId] = React.useState("");
  const [manualBotId, setManualBotId] = React.useState("");
  const [clientId, setClientId] = React.useState("");
  const [clientSecret, setClientSecret] = React.useState("");
  const [trackedGrants, setTrackedGrants] = React.useState<readonly TrackedConnectorGrant[]>([]);
  const [pendingRevocation, setPendingRevocation] =
    React.useState<PendingConnectorRevocation | null>(null);
  const [statusBanner, setStatusBanner] = React.useState<string | null>(null);
  const [actionError, setActionError] = React.useState<string | null>(null);

  const requireVerifiedMarketplace = policyLock?.lock.require_verified_marketplace === true;
  const [adding, setAdding] = React.useState(false);

  /** Display details; a server the owner added goes by the name they gave it. */
  const describe = (connector: ConnectorListingView): ConnectorInfo =>
    connector.added_by_you
      ? {
          name: connector.name ?? connector.connector_id,
          description: intl.formatMessage({
            id: "connectors.addedDescription",
            defaultMessage: "Your own MCP server",
          }),
          category: "Developer tools",
        }
      : connectorInfo(connector.connector_id);

  const marketplaceLock: EnterprisePolicyLock = {
    policyId: "require_verified_marketplace",
    policyName: intl.formatMessage({
      id: "connectors.policyVerifiedOnlyName",
      defaultMessage: "Require verified marketplace",
    }),
    reason: intl.formatMessage({
      id: "connectors.policyVerifiedOnlyReason",
      defaultMessage:
        "Unverified connectors cannot be granted or enabled in the UI and are enforced server-side.",
    }),
  };

  const grantConnectorMutation = useMutation({
    mutationFn: (vars: { connector: ConnectorListingView; botId: string; botName: string }) =>
      api.grantConnector(vars.connector.id, {
        bot_id: vars.botId,
        tools_allowed: vars.connector.tools,
      }),
    onSuccess: (grant, vars) => {
      setActionError(null);
      setTrackedGrants((prev) => [
        { grant, connectorId: vars.connector.connector_id, botName: vars.botName },
        ...prev,
      ]);
      setStatusBanner(
        intl.formatMessage(
          {
            id: "connectors.grantCreatedBanner",
            defaultMessage: "Granted {connectorId} to {botName} (grant ID: {grantId}).",
          },
          { connectorId: vars.connector.connector_id, botName: vars.botName, grantId: grant.id },
        ),
      );
    },
    onError: (err: unknown) => {
      setActionError(err instanceof Error ? err.message : "Failed to grant connector access.");
    },
  });

  const oauthMutation = useMutation({
    mutationFn: async (vars: {
      connector: ConnectorListingView;
      clientId: string;
      clientSecret: string;
    }) => {
      const installId =
        vars.connector.install_id ?? (await api.installConnector(vars.connector.id)).id;
      return api.startConnectorOAuth(installId, {
        client_id: vars.clientId,
        ...(vars.clientSecret ? { client_secret: vars.clientSecret } : {}),
      });
    },
    onSuccess: (resp, vars) => {
      setActionError(null);
      setClientSecret("");
      window.open(resp.authorization_url, "_blank", "noopener");
      setStatusBanner(
        intl.formatMessage(
          {
            id: "connectors.oauthOpened",
            defaultMessage:
              "Finish signing in to {connectorId} in the new tab, then refresh this page.",
          },
          { connectorId: connectorInfo(vars.connector.connector_id).name },
        ),
      );
      void connectorsQuery.refetch();
    },
    onError: (err: unknown) => {
      setActionError(err instanceof Error ? err.message : "Failed to start OAuth.");
    },
  });

  const revokeGrantMutation = useMutation({
    mutationFn: (target: PendingConnectorRevocation) =>
      api.revokeConnectorGrant(target.connectorRecordId, target.grantId),
    onSuccess: (_data, target) => {
      setTrackedGrants((prev) => prev.filter((entry) => entry.grant.id !== target.grantId));
      setPendingRevocation(null);
      setActionError(null);
      setStatusBanner(
        intl.formatMessage(
          {
            id: "connectors.grantRevokedBanner",
            defaultMessage:
              "Connector grant revoked for {connectorId} ({botLabel}, grant ID: {grantId}).",
          },
          { connectorId: target.connectorId, botLabel: target.botLabel, grantId: target.grantId },
        ),
      );
    },
    onError: (err: unknown) => {
      setPendingRevocation(null);
      setActionError(err instanceof Error ? err.message : "Failed to revoke connector grant.");
    },
  });

  const refreshServerMutation = useMutation({
    mutationFn: (installId: string) => api.refreshMcpServer(installId),
    onSuccess: (server) => {
      setActionError(null);
      setOpenId(null);
      setStatusBanner(
        intl.formatMessage(
          {
            id: "connectors.serverRefreshed",
            defaultMessage:
              "{count, plural, =0 {No tools changed.} one {# tool accepted as changed.} other {# tools accepted as changed.}}",
          },
          { count: server.changed.length },
        ),
      );
      void connectorsQuery.refetch();
    },
    onError: (err: unknown) => {
      setOpenId(null);
      setActionError(err instanceof Error ? err.message : String(err));
    },
  });

  const removeServerMutation = useMutation({
    mutationFn: (installId: string) => api.removeConnector(installId),
    onSuccess: () => {
      setActionError(null);
      setOpenId(null);
      void connectorsQuery.refetch();
    },
    onError: (err: unknown) => {
      setOpenId(null);
      setActionError(err instanceof Error ? err.message : String(err));
    },
  });

  const bots = botsQuery.data ?? [];
  const botOptions: SelectOption[] = bots.map((bot) => ({ value: bot.id, label: bot.name }));

  const connectors = connectorsQuery.data ?? [];
  const loadError = connectorsQuery.error;
  // A server added without a token needs no sign-in, so "installed" already works.
  const isLive = (c: ConnectorListingView): boolean =>
    c.install_state === "connected" || (c.added_by_you === true && c.install_state === "installed");
  const connectedCount = connectors.filter(isLive).length;

  const needle = query.trim().toLowerCase();
  const visible = connectors.filter((c) => {
    const info = describe(c);
    if (category !== "all" && info.category !== category) {
      return false;
    }
    return (
      needle.length === 0 ||
      info.name.toLowerCase().includes(needle) ||
      info.description.toLowerCase().includes(needle) ||
      c.connector_id.toLowerCase().includes(needle)
    );
  });
  const shown = connectedOnly ? visible.filter(isLive) : visible;
  // One section per category, in a fixed order, so the page reads like a directory.
  const sections = CONNECTOR_CATEGORIES.map((name) => ({
    name,
    items: shown.filter((c) => describe(c).category === name),
  })).filter((section) => section.items.length > 0);

  // An app that has just become connected gets a short celebration on its card.
  const connectedBefore = React.useRef<ReadonlySet<string> | null>(null);
  const [justConnected, setJustConnected] = React.useState<ReadonlySet<string>>(new Set());
  const connectedKey = connectors
    .filter((c) => c.install_state === "connected")
    .map((c) => c.id)
    .join(",");
  React.useEffect(() => {
    const now = new Set(connectedKey === "" ? [] : connectedKey.split(","));
    const before = connectedBefore.current;
    connectedBefore.current = now;
    if (before === null) {
      return;
    }
    const fresh = [...now].filter((id) => !before.has(id));
    if (fresh.length === 0) {
      return;
    }
    setJustConnected(new Set(fresh));
    const timer = window.setTimeout(() => {
      setJustConnected(new Set());
    }, 2_600);
    return () => {
      window.clearTimeout(timer);
    };
  }, [connectedKey]);

  const open = connectors.find((c) => c.id === openId) ?? null;

  const openConnector = (connector: ConnectorListingView): void => {
    setOpenId(connector.id);
    setClientId("");
    setClientSecret("");
    setManualBotId("");
    setSelectedBotId("");
  };

  const renderCard = (connector: ConnectorListingView): React.ReactElement => {
    const info = describe(connector);
    const isVerified = connector.trust === "verified";
    const isLockedByPolicy = requireVerifiedMarketplace && !isVerified;
    const isConnected = isLive(connector);
    return (
      <article
        key={connector.id}
        className="connector-card"
        data-just-connected={justConnected.has(connector.id)}
      >
        <ConnectorLogo connectorId={connector.connector_id} />
        <div className="connector-card__text">
          <h3 className="connector-card__name">{info.name}</h3>
          <p className="connector-card__desc">{info.description}</p>
          <span className="connector-card__id">{connector.connector_id}</span>
          {isVerified ? null : (
            <Badge variant="warning">
              <FormattedMessage id="connectors.unverifiedBadge" defaultMessage="Unverified" />
            </Badge>
          )}
          {isLockedByPolicy ? <PolicyLockIndicator lock={marketplaceLock} /> : null}
        </div>
        <Button
          variant="secondary"
          size="sm"
          className="connector-card__action"
          disabled={isLockedByPolicy}
          {...(isLockedByPolicy ? { policyLock: marketplaceLock } : {})}
          aria-label={
            isConnected
              ? intl.formatMessage(
                  { id: "connectors.manageNamed", defaultMessage: "Manage {name}" },
                  { name: info.name },
                )
              : intl.formatMessage(
                  { id: "connectors.connectNamed", defaultMessage: "Connect {name}" },
                  { name: info.name },
                )
          }
          onClick={() => {
            if (!isLockedByPolicy) {
              openConnector(connector);
            }
          }}
        >
          {isConnected ? (
            <FormattedMessage id="connectors.manage" defaultMessage="Manage" />
          ) : (
            <FormattedMessage id="connectors.oauthConnect" defaultMessage="Connect" />
          )}
        </Button>
      </article>
    );
  };

  const renderDialog = (connector: ConnectorListingView): React.ReactElement => {
    const info = describe(connector);
    const isVerified = connector.trust === "verified";
    const isLockedByPolicy = requireVerifiedMarketplace && !isVerified;
    const effectiveBotId =
      botOptions.length > 0 ? selectedBotId || (botOptions[0]?.value ?? "") : manualBotId.trim();
    const matchedBot = bots.find((b) => b.id === effectiveBotId);
    const grants = trackedGrants.filter((g) => g.connectorId === connector.connector_id);
    const closeLabel = intl.formatMessage({
      id: "ui.confirmDialog.close",
      defaultMessage: "Close dialog",
    });
    return (
      <DialogPrimitive.Root
        open
        onOpenChange={(next) => {
          if (!next) {
            setOpenId(null);
          }
        }}
      >
        <DialogPrimitive.Portal>
          <DialogPrimitive.Overlay className="ui-dialog-overlay" />
          <DialogPrimitive.Content className="ui-dialog-content connector-dialog">
            <div className="connector-dialog__head">
              <ConnectorLogo connectorId={connector.connector_id} size={48} />
              <div className="connector-dialog__title">
                <DialogPrimitive.Title className="ui-dialog-title">
                  {info.name}
                </DialogPrimitive.Title>
                <DialogPrimitive.Description className="connector-dialog__desc">
                  {info.description}
                </DialogPrimitive.Description>
              </div>
              <DialogPrimitive.Close asChild>
                <Button variant="ghost" size="sm" aria-label={closeLabel}>
                  <X size={16} aria-hidden="true" />
                </Button>
              </DialogPrimitive.Close>
            </div>

            <div className="cluster">
              <Badge variant={badgeVariantForTrust(connector.trust)}>
                {isVerified
                  ? intl.formatMessage({
                      id: "connectors.verifiedBadge",
                      defaultMessage: "Verified",
                    })
                  : intl.formatMessage({
                      id: "connectors.unverifiedBadge",
                      defaultMessage: "Unverified",
                    })}
              </Badge>
              <Badge variant={badgeVariantForReviewStatus(connector.review_status)}>
                {connector.review_status}
              </Badge>
              <Badge variant={badgeVariantForInstallState(connector.install_state)}>
                {connector.install_state}
              </Badge>
            </div>
            <p className="ui-field__hint">
              <FormattedMessage
                id="connectors.metadataSummary"
                defaultMessage="Publisher: {publisher} • Version {version} • Visibility: {visibility} • Registered {createdAt}"
                values={{
                  publisher: connector.publisher,
                  version: connector.version,
                  visibility: connector.visibility,
                  createdAt: formatExplicitTimestamp(connector.created_at, timeZone, intl.locale),
                }}
              />
            </p>

            {!isVerified && !isLockedByPolicy ? (
              <Banner variant="warning" role="status">
                <ShieldAlert size={14} aria-hidden="true" />{" "}
                <FormattedMessage
                  id="connectors.unverifiedWarning"
                  defaultMessage="This connector is not verified by Uggla. Review requested scopes before enabling."
                />
              </Banner>
            ) : null}

            {connector.added_by_you ? null : (
              <div className="cluster">
                <span>
                  <FormattedMessage
                    id="connectors.permissionsHeading"
                    defaultMessage="Permissions:"
                  />
                </span>
                {connector.permissions.length > 0 ? (
                  connector.permissions.map((perm) => (
                    <Badge key={perm} variant="neutral">
                      {perm}
                    </Badge>
                  ))
                ) : (
                  <span>
                    <FormattedMessage id="connectors.noPermissions" defaultMessage="None" />
                  </span>
                )}
              </div>
            )}

            {connector.added_by_you && connector.install_id ? (
              <section className="connector-dialog__section">
                <p className="ui-field__hint">{connector.tools.join(", ")}</p>
                <div className="cluster">
                  <Button
                    variant="secondary"
                    disabled={refreshServerMutation.isPending}
                    onClick={() => {
                      refreshServerMutation.mutate(connector.install_id ?? "");
                    }}
                  >
                    <FormattedMessage id="connectors.refreshTools" defaultMessage="Refresh tools" />
                  </Button>
                  <Button
                    variant="danger"
                    disabled={removeServerMutation.isPending}
                    onClick={() => {
                      removeServerMutation.mutate(connector.install_id ?? "");
                    }}
                  >
                    <FormattedMessage id="connectors.removeServer" defaultMessage="Remove server" />
                  </Button>
                </div>
              </section>
            ) : null}

            {connector.added_by_you ? null : (
              <section className="connector-dialog__section">
                <h4>
                  <FormattedMessage
                    id="connectors.signInHeading"
                    defaultMessage="Sign in with your own OAuth app"
                  />
                </h4>
                <OAuthSetupGuide
                  connectorId={connector.connector_id}
                  onUseBundled={() => {
                    oauthMutation.mutate({ connector, clientId: "", clientSecret: "" });
                  }}
                />
                <div className="cluster">
                  <Input
                    label={intl.formatMessage({
                      id: "connectors.oauthClientId",
                      defaultMessage: "OAuth client ID",
                    })}
                    value={clientId}
                    disabled={isLockedByPolicy}
                    onChange={(e) => {
                      setClientId(e.target.value);
                    }}
                  />
                  <Input
                    label={intl.formatMessage({
                      id: "connectors.oauthClientSecret",
                      defaultMessage: "Client secret (if required)",
                    })}
                    type="password"
                    autoComplete="off"
                    value={clientSecret}
                    disabled={isLockedByPolicy}
                    onChange={(e) => {
                      setClientSecret(e.target.value);
                    }}
                  />
                  <Button
                    variant="primary"
                    disabled={clientId.trim().length === 0 || oauthMutation.isPending}
                    onClick={() => {
                      if (clientId.trim().length > 0) {
                        oauthMutation.mutate({
                          connector,
                          clientId: clientId.trim(),
                          clientSecret: clientSecret.trim(),
                        });
                      }
                    }}
                  >
                    <FormattedMessage id="connectors.oauthConnect" defaultMessage="Connect" />
                  </Button>
                </div>
              </section>
            )}

            <section className="connector-dialog__section">
              <h4>
                <FormattedMessage
                  id="connectors.accessHeading"
                  defaultMessage="Give a bot access"
                />
              </h4>
              <div className="cluster">
                {botOptions.length > 0 ? (
                  <Select
                    label={intl.formatMessage({
                      id: "connectors.targetBotLabel",
                      defaultMessage: "Target bot",
                    })}
                    options={botOptions}
                    value={selectedBotId || (botOptions[0]?.value ?? "")}
                    disabled={isLockedByPolicy}
                    onValueChange={setSelectedBotId}
                  />
                ) : (
                  <Input
                    label={intl.formatMessage({
                      id: "connectors.targetBotIdLabel",
                      defaultMessage: "Target bot ID",
                    })}
                    value={manualBotId}
                    disabled={isLockedByPolicy}
                    onChange={(e) => {
                      setManualBotId(e.target.value);
                    }}
                    placeholder="UUID"
                  />
                )}
                <Button
                  variant="primary"
                  disabled={effectiveBotId.length === 0 || grantConnectorMutation.isPending}
                  {...(isLockedByPolicy ? { policyLock: marketplaceLock } : {})}
                  onClick={() => {
                    if (isLockedByPolicy || effectiveBotId.length === 0) {
                      return;
                    }
                    grantConnectorMutation.mutate({
                      connector,
                      botId: effectiveBotId,
                      botName: matchedBot?.name ?? effectiveBotId,
                    });
                  }}
                >
                  <Plug size={14} aria-hidden="true" />
                  <FormattedMessage id="connectors.grantAccess" defaultMessage="Grant access" />
                </Button>
              </div>
              {isLockedByPolicy ? <PolicyLockIndicator lock={marketplaceLock} /> : null}
            </section>

            {grants.length > 0 ? (
              <section className="connector-dialog__section">
                <h4>
                  <FormattedMessage id="connectors.grantsTitle" defaultMessage="Connector grants" />
                </h4>
                {grants.map(({ grant, connectorId, botName }) => (
                  <div key={grant.id} className="ui-switch-row">
                    <div>
                      <strong>{botName}</strong> ({grant.id})
                      <p className="ui-field__hint">
                        <FormattedMessage
                          id="connectors.grantedToolsSummary"
                          defaultMessage="Tools: {tools} • Granted at {timestamp}"
                          values={{
                            tools: grant.tools_allowed.join(", ") || "none",
                            timestamp: formatExplicitTimestamp(
                              grant.created_at,
                              timeZone,
                              intl.locale,
                            ),
                          }}
                        />
                      </p>
                    </div>
                    <Button
                      variant="danger"
                      size="sm"
                      onClick={() => {
                        setPendingRevocation({
                          connectorRecordId: grant.install_id,
                          connectorId,
                          grantId: grant.id,
                          botLabel: botName,
                        });
                      }}
                    >
                      <FormattedMessage
                        id="connectors.revokeAccess"
                        defaultMessage="Revoke access"
                      />
                    </Button>
                  </div>
                ))}
              </section>
            ) : null}
          </DialogPrimitive.Content>
        </DialogPrimitive.Portal>
      </DialogPrimitive.Root>
    );
  };

  return (
    <main className="stack connectors-page" aria-labelledby="connectors-page-title">
      <header className="connectors-head">
        <h1 id="connectors-page-title">
          <FormattedMessage id="connectors.title" defaultMessage="Connect apps" />
        </h1>
        <span className="connectors-count">
          <FormattedMessage
            id="connectors.connectedCount"
            defaultMessage="{count, number} connected"
            values={{ count: connectedCount }}
          />
        </span>
        {session?.edition === "local" && !requireVerifiedMarketplace ? (
          <Button
            variant="secondary"
            size="sm"
            onClick={() => {
              setAdding(true);
            }}
          >
            <FormattedMessage id="connectors.addServer" defaultMessage="Add your own server" />
          </Button>
        ) : null}
      </header>

      {adding ? (
        <AddServerDialog
          onClose={() => {
            setAdding(false);
          }}
          onAdded={(server, name) => {
            setAdding(false);
            setActionError(null);
            setStatusBanner(
              intl.formatMessage(
                {
                  id: "connectors.serverAdded",
                  defaultMessage:
                    "Added {name} with {count, plural, one {# tool} other {# tools}}. Give a bot access to use it.",
                },
                { name, count: server.tools.length },
              ),
            );
            void connectorsQuery.refetch();
          }}
        />
      ) : null}

      {requireVerifiedMarketplace ? (
        <Banner
          variant="warning"
          role="status"
          title={intl.formatMessage({
            id: "policy.lockedByOrg",
            defaultMessage: "Locked by organization policy",
          })}
        >
          <FormattedMessage
            id="connectors.policyLockServerBanner"
            defaultMessage="Unverified marketplace connectors are disabled by enterprise policy and enforced server-side."
          />
        </Banner>
      ) : null}

      {statusBanner ? (
        <Banner variant="info" role="status">
          {statusBanner}
        </Banner>
      ) : null}

      {actionError ? (
        <Banner variant="danger" role="alert">
          {actionError}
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

      <div className="connectors-search">
        <Search size={16} aria-hidden="true" />
        <input
          type="search"
          value={query}
          aria-label={intl.formatMessage({
            id: "connectors.search",
            defaultMessage: "Search apps",
          })}
          placeholder={intl.formatMessage({
            id: "connectors.searchPlaceholder",
            defaultMessage: "Search apps…",
          })}
          onChange={(e) => {
            setQuery(e.target.value);
          }}
        />
      </div>

      <div
        className="connectors-chips"
        role="group"
        aria-label={intl.formatMessage({
          id: "connectors.categories",
          defaultMessage: "Categories",
        })}
      >
        <button
          type="button"
          className="connectors-chip"
          aria-pressed={category === "all"}
          onClick={() => {
            setCategory("all");
          }}
        >
          <FormattedMessage id="connectors.categoryAll" defaultMessage="All" />
        </button>
        {CONNECTOR_CATEGORIES.map((name) => (
          <button
            key={name}
            type="button"
            className="connectors-chip"
            aria-pressed={category === name}
            onClick={() => {
              setCategory(name);
            }}
          >
            {name}
          </button>
        ))}
        <Switch
          id="connectors-connected-only"
          label={intl.formatMessage({
            id: "connectors.connectedOnly",
            defaultMessage: "Connected only",
          })}
          checked={connectedOnly}
          onCheckedChange={setConnectedOnly}
        />
      </div>

      {connectorsQuery.isLoading ? (
        <div className="connectors-grid" role="status">
          <span className="sr-only">
            <FormattedMessage id="common.loading" defaultMessage="Loading..." />
          </span>
          {Array.from({ length: 9 }, (_, i) => (
            <div key={i} className="connector-card">
              <Skeleton width="2.5rem" height="2.5rem" />
              <div className="connector-card__text stack">
                <Skeleton width="55%" />
                <Skeleton width="80%" height="0.75rem" />
              </div>
            </div>
          ))}
        </div>
      ) : shown.length === 0 ? (
        <p>
          <FormattedMessage
            id="connectors.emptyCatalog"
            defaultMessage="No connectors available in the catalog."
          />
        </p>
      ) : (
        <>
          {sections.map((section) => (
            <section key={section.name} className="connectors-section">
              <h2>{section.name}</h2>
              <div className="connectors-grid">{section.items.map(renderCard)}</div>
            </section>
          ))}
        </>
      )}

      {open ? renderDialog(open) : null}

      <ConfirmDialog
        open={pendingRevocation !== null}
        onOpenChange={(next) => {
          if (!next) {
            setPendingRevocation(null);
          }
        }}
        title={intl.formatMessage({
          id: "connectors.confirmRevokeTitle",
          defaultMessage: "Revoke connector grant?",
        })}
        description={
          pendingRevocation
            ? intl.formatMessage(
                {
                  id: "connectors.confirmRevokeDescription",
                  defaultMessage:
                    "Revoke connector {connectorId} access for {botLabel} (grant {grantId})?",
                },
                {
                  connectorId: pendingRevocation.connectorId,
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
    </main>
  );
}
