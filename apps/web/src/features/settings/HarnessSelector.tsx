import * as React from "react";
import { Check, Code2, Copy, Cpu, Info, Plus, RotateCcw, Sparkles, Terminal } from "lucide-react";
import { FormattedMessage, useIntl } from "react-intl";
import type { HarnessInfo, HarnessesView, HarnessLoginResp } from "../../api/types";
import { copyText } from "../../components/copyText";
import {
  GlassDialog,
  GlassDialogContent,
  GlassDialogDescription,
  GlassDialogTitle,
} from "@/components/glass/dialog";
import { Banner, Button, Card, Select, Skeleton, Tooltip } from "../../components/ui";
import { MODELS_CHANGED_EVENT, announceModelsChanged } from "../../state/modelsChanged";
import { useUgglaApp } from "../../state/sessionStore";
import { HarnessSteps } from "./HarnessSteps";

interface HarnessVisual {
  readonly icon: React.ComponentType<{ size?: number; "aria-hidden"?: boolean }>;
  readonly accentClass: string;
}

/**
 * Pluggable registry mapping harness IDs to their visual metadata.
 * Adding future harnesses only requires a new entry here.
 */
const HARNESS_VISUALS: Readonly<Record<string, HarnessVisual>> = {
  antigravity: { icon: Sparkles, accentClass: "harness-card__icon--antigravity" },
  "claude-code": { icon: Terminal, accentClass: "harness-card__icon--claude" },
  codex: { icon: Code2, accentClass: "harness-card__icon--default" },
};

const DEFAULT_VISUAL: HarnessVisual = { icon: Cpu, accentClass: "harness-card__icon--default" };

/** Stands for "the harness's own choice"; no model or effort is called that. */
const OWN_CHOICE = "harness:own";

export interface HarnessSelectorProps {
  /** Called whenever the active harness changes so dependent model views can refresh. */
  readonly onChanged?: () => void;
}

/**
 * Horizontal **Harness** card selector wired to `/v1/settings/harnesses`.
 * Zero token handling: local CLIs/adapters own all authentication and credentials.
 */
export function HarnessSelector({ onChanged }: HarnessSelectorProps): React.ReactElement | null {
  const intl = useIntl();
  const { api } = useUgglaApp();
  const [view, setView] = React.useState<HarnessesView | null>(null);
  const [loading, setLoading] = React.useState(true);
  const [busyId, setBusyId] = React.useState<string | null>(null);
  const [error, setError] = React.useState<string | null>(null);
  const [installTarget, setInstallTarget] = React.useState<HarnessInfo | null>(null);
  const [copiedCmd, setCopiedCmd] = React.useState(false);
  const [loginInfo, setLoginInfo] = React.useState<HarnessLoginResp | null>(null);

  const load = React.useCallback(async () => {
    setLoading(true);
    setError(null);
    try {
      const next = await api.listHarnesses();
      setView(next);
    } catch (err: unknown) {
      setError(
        err instanceof Error
          ? err.message
          : intl.formatMessage({
              id: "settings.harness.loadError",
              defaultMessage: "Could not check installed harnesses.",
            }),
      );
    } finally {
      setLoading(false);
    }
  }, [api, intl]);

  React.useEffect(() => {
    void load();
  }, [load]);

  // A sign-in finished on another page ends in the background: look until the card says so. The
  // server gives up after fifteen minutes, and so does this.
  const pendingId = loginInfo?.ok === true && loginInfo.url !== undefined ? loginInfo.id : null;
  React.useEffect(() => {
    if (pendingId === null) return;
    let looks = 0;
    const timer = window.setInterval(() => {
      looks += 1;
      if (looks > 180) {
        window.clearInterval(timer);
        return;
      }
      api
        .listHarnesses()
        .then((next) => {
          setView(next);
          const done = next.harnesses.find((h) => h.id === pendingId)?.account !== undefined;
          if (done) {
            setLoginInfo(null);
            onChanged?.();
          }
        })
        .catch(() => undefined);
    }, 5000);
    return () => {
      window.clearInterval(timer);
    };
  }, [api, onChanged, pendingId]);

  // Antigravity can also be chosen or stopped in the provider list below; follow it there.
  React.useEffect(() => {
    const onChange = (): void => {
      void load();
    };
    window.addEventListener(MODELS_CHANGED_EVENT, onChange);
    return () => {
      window.removeEventListener(MODELS_CHANGED_EVENT, onChange);
    };
  }, [load]);

  React.useEffect(() => {
    if (!copiedCmd) return;
    const timer = window.setTimeout(() => {
      setCopiedCmd(false);
    }, 1800);
    return () => {
      window.clearTimeout(timer);
    };
  }, [copiedCmd]);

  const handleSelect = async (harness: HarnessInfo): Promise<void> => {
    if (harness.status !== "ready" && harness.status !== "in_use") {
      return;
    }
    setBusyId(harness.id);
    setError(null);
    try {
      const next = await api.selectHarness(harness.id);
      setView(next);
      onChanged?.();
      // The chat shows which harness answers.
      announceModelsChanged();
    } catch (err: unknown) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyId(null);
    }
  };

  // Open conversations move to it with their next message.
  const handleChoose = async (
    harness: HarnessInfo,
    part: "model" | "effort",
    value: string,
  ): Promise<void> => {
    const next = { model: harness.model, effort: harness.effort, [part]: value };
    setBusyId(harness.id);
    setError(null);
    try {
      setView(
        await api.chooseHarnessModel(harness.id, {
          ...(next.model && next.model !== OWN_CHOICE ? { model: next.model } : {}),
          ...(next.effort && next.effort !== OWN_CHOICE ? { effort: next.effort } : {}),
        }),
      );
    } catch (err: unknown) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyId(null);
    }
  };

  // Chat goes back to the model chosen below.
  const handleStop = async (harness: HarnessInfo): Promise<void> => {
    setBusyId(harness.id);
    setError(null);
    try {
      await api.clearActiveHarness();
      onChanged?.();
      // Reloads this card too, and tells the chat and the provider list.
      announceModelsChanged();
    } catch (err: unknown) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyId(null);
    }
  };

  const handleLogin = async (harness: HarnessInfo): Promise<void> => {
    setBusyId(harness.id);
    setError(null);
    setLoginInfo(null);
    try {
      const resp = await api.loginHarness(harness.id);
      setLoginInfo(resp);
      // A failed sign-in also changes the card (to "Signed out"), so reload either way.
      await load();
      if (resp.ok) {
        onChanged?.();
      }
    } catch (err: unknown) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusyId(null);
    }
  };

  const handleCopyCommand = (cmd: string): void => {
    void copyText(cmd).then((ok) => {
      if (ok) {
        setCopiedCmd(true);
      }
    });
  };

  const ownChoice = intl.formatMessage({
    id: "settings.harness.ownChoice",
    defaultMessage: "Chosen by the agent",
  });

  return (
    <Card
      as="section"
      data-testid="harness-selector"
      title={
        <span className="harness-header">
          <span>
            <FormattedMessage id="settings.harness.title" defaultMessage="Harness" />
          </span>
          <Tooltip
            content={intl.formatMessage({
              id: "settings.harness.tooltip",
              defaultMessage:
                "Antigravity uses your own sign-in in agy on this computer. Claude Code runs with an Anthropic API key, or with your own sign-in if this server is set up for it. Uggla never reads or stores sign-in tokens.",
            })}
          >
            <button
              type="button"
              className="icon-button harness-info-btn"
              aria-label={intl.formatMessage({
                id: "settings.harness.infoLabel",
                defaultMessage: "About harnesses",
              })}
            >
              <Info size={16} aria-hidden="true" />
            </button>
          </Tooltip>
        </span>
      }
    >
      <div className="stack">
        {view?.shared_server_mode ? (
          <Banner variant="warning" role="alert" data-testid="harness-shared-warning">
            <FormattedMessage
              id="settings.harness.sharedWarning"
              defaultMessage="Coding agents are turned off on a shared server: they would run on the server itself, with its network."
            />
          </Banner>
        ) : null}

        {error ? (
          <Banner
            variant="danger"
            role="alert"
            actions={
              <Button
                variant="secondary"
                size="sm"
                onClick={() => {
                  void load();
                }}
              >
                <RotateCcw size={14} aria-hidden="true" />
                <span>
                  <FormattedMessage id="error.retry" defaultMessage="Retry" />
                </span>
              </Button>
            }
          >
            {error}
          </Banner>
        ) : null}

        {loginInfo ? (
          <Banner variant={loginInfo.ok ? "info" : "warning"} role="status">
            <div className="stack stack--sm">
              <span>
                {loginInfo.message ??
                  (loginInfo.ok
                    ? intl.formatMessage({
                        id: "settings.harness.loginStarted",
                        defaultMessage: "Sign-in flow started. Complete authentication in the CLI.",
                      })
                    : intl.formatMessage({
                        id: "settings.harness.loginFailed",
                        defaultMessage: "Sign-in flow could not be completed.",
                      }))}
              </span>
              {loginInfo.url ? (
                <a href={loginInfo.url} target="_blank" rel="noreferrer noopener">
                  {loginInfo.url}
                </a>
              ) : null}
              {loginInfo.code ? (
                <span data-testid="harness-login-code">
                  <FormattedMessage
                    id="settings.harness.loginCode"
                    defaultMessage="Code: {code}"
                    values={{ code: <strong key="code">{loginInfo.code}</strong> }}
                  />
                </span>
              ) : null}
            </div>
          </Banner>
        ) : null}

        {loading && view === null ? (
          <div className="harness-grid" role="status">
            <span className="sr-only">
              <FormattedMessage id="common.loading" defaultMessage="Loading..." />
            </span>
            <Skeleton height="6.5rem" />
            <Skeleton height="6.5rem" />
          </div>
        ) : null}

        {view !== null ? (
          <div className="harness-grid" role="list">
            {view.harnesses.map((harness) => {
              const visual = HARNESS_VISUALS[harness.id] ?? DEFAULT_VISUAL;
              const Icon = visual.icon;
              const active = harness.status === "in_use";
              const selectable = harness.status === "ready";
              const muted =
                harness.status === "not_installed" || harness.status === "unauthenticated";
              const busy = busyId === harness.id;

              return (
                <div
                  key={harness.id}
                  role="listitem"
                  className="harness-card"
                  data-status={harness.status}
                  data-harness-id={harness.id}
                >
                  <div className="harness-card__top">
                    <span
                      className={`harness-card__icon ${muted ? "harness-card__icon--muted" : visual.accentClass}`}
                      aria-hidden="true"
                    >
                      <Icon size={20} aria-hidden />
                    </span>
                    <div className="harness-card__title-wrap">
                      <span className="harness-card__name">{harness.name}</span>
                      {harness.status === "unauthenticated" ? (
                        <span className="harness-card__status-text harness-card__status-text--warn">
                          {harness.can_sign_in || harness.sign_in_command !== undefined ? (
                            <FormattedMessage
                              id="settings.harness.signedOut"
                              defaultMessage="Signed out"
                            />
                          ) : (
                            <FormattedMessage
                              id="settings.harness.needsApiKey"
                              defaultMessage="Needs {env}"
                              values={{ env: harness.api_key_env }}
                            />
                          )}
                        </span>
                      ) : harness.status === "error" ? (
                        <span className="harness-card__status-text harness-card__status-text--error">
                          {harness.error ??
                            intl.formatMessage({
                              id: "settings.harness.errorState",
                              defaultMessage: "Unavailable",
                            })}
                        </span>
                      ) : harness.account !== undefined ? (
                        <span className="harness-card__status-text">{harness.account}</span>
                      ) : harness.models.length > 0 ? (
                        <span className="harness-card__status-text">
                          <FormattedMessage
                            id="settings.harness.modelCount"
                            defaultMessage="{count, plural, one {# model} other {# models}}"
                            values={{ count: harness.models.length }}
                          />
                        </span>
                      ) : null}
                      {harness.status === "unauthenticated" &&
                      harness.id === "claude-code" &&
                      harness.sign_in_command === undefined ? (
                        <span className="harness-card__status-text">
                          <FormattedMessage
                            id="settings.harness.whyApiKey"
                            defaultMessage="Anthropic asks apps like Uggla to use an API key, not your Claude login. Set {env} for the Uggla server and restart it."
                            values={{ env: harness.api_key_env }}
                          />
                        </span>
                      ) : null}
                      {harness.confinement === "none" && harness.status !== "not_installed" ? (
                        <span className="harness-card__status-text harness-card__status-text--warn">
                          <FormattedMessage
                            id="settings.harness.unconfined"
                            defaultMessage="Runs without a sandbox on this computer"
                          />
                        </span>
                      ) : harness.confinement !== undefined &&
                        harness.status !== "not_installed" ? (
                        <span className="harness-card__status-text">
                          <FormattedMessage
                            id="settings.harness.confined"
                            defaultMessage="Shut in by this computer's sandbox"
                          />
                        </span>
                      ) : null}
                    </div>
                  </div>

                  {harness.sign_in_command !== undefined && !view.shared_server_mode ? (
                    <HarnessSteps harness={harness} />
                  ) : null}

                  {active && harness.can_choose_model && harness.models.length > 0 ? (
                    <div className="stack stack--sm">
                      <Select
                        label={intl.formatMessage({
                          id: "settings.harness.model",
                          defaultMessage: "Model",
                        })}
                        value={harness.model ?? OWN_CHOICE}
                        disabled={busy}
                        options={[
                          { value: OWN_CHOICE, label: ownChoice },
                          ...harness.models.map((m) => ({ value: m.id, label: m.name ?? m.id })),
                        ]}
                        onValueChange={(value) => {
                          void handleChoose(harness, "model", value);
                        }}
                      />
                      {harness.efforts && harness.efforts.length > 0 ? (
                        <Select
                          label={intl.formatMessage({
                            id: "settings.harness.effort",
                            defaultMessage: "Reasoning effort",
                          })}
                          value={harness.effort ?? OWN_CHOICE}
                          disabled={busy}
                          options={[
                            { value: OWN_CHOICE, label: ownChoice },
                            ...harness.efforts.map((e) => ({ value: e, label: e })),
                          ]}
                          onValueChange={(value) => {
                            void handleChoose(harness, "effort", value);
                          }}
                        />
                      ) : null}
                    </div>
                  ) : null}

                  <div className="harness-card__footer">
                    {active ? (
                      <>
                        <span className="harness-pill harness-pill--active">
                          <span className="harness-pill__dot" aria-hidden="true" />
                          <FormattedMessage id="settings.harness.inUse" defaultMessage="In use" />
                        </span>
                        <Button
                          variant="secondary"
                          size="sm"
                          disabled={busy}
                          data-testid="harness-stop"
                          onClick={() => {
                            void handleStop(harness);
                          }}
                        >
                          <FormattedMessage
                            id="settings.harness.stopUsing"
                            defaultMessage="Stop using"
                          />
                        </Button>
                      </>
                    ) : selectable ? (
                      <Button
                        variant="secondary"
                        size="sm"
                        disabled={busy}
                        onClick={() => {
                          void handleSelect(harness);
                        }}
                      >
                        <FormattedMessage id="settings.harness.use" defaultMessage="Use" />
                      </Button>
                    ) : harness.status === "unauthenticated" && harness.can_sign_in ? (
                      <Button
                        variant="primary"
                        size="sm"
                        className="harness-signin-btn"
                        disabled={busy}
                        onClick={() => {
                          void handleLogin(harness);
                        }}
                      >
                        <FormattedMessage id="settings.harness.signIn" defaultMessage="Sign in" />
                      </Button>
                    ) : harness.status === "not_installed" &&
                      harness.sign_in_command === undefined ? (
                      <Button
                        variant="secondary"
                        size="sm"
                        className="harness-add-btn"
                        onClick={() => {
                          setInstallTarget(harness);
                        }}
                      >
                        <Plus size={14} aria-hidden="true" />
                        <span>
                          <FormattedMessage id="settings.harness.add" defaultMessage="Add" />
                        </span>
                      </Button>
                    ) : (
                      <Button
                        variant="secondary"
                        size="sm"
                        disabled={busy}
                        onClick={() => {
                          void load();
                        }}
                      >
                        <RotateCcw size={14} aria-hidden="true" />
                        <span>
                          {harness.sign_in_command !== undefined ? (
                            <FormattedMessage
                              id="settings.harness.recheck"
                              defaultMessage="Check again"
                            />
                          ) : (
                            <FormattedMessage id="error.retry" defaultMessage="Retry" />
                          )}
                        </span>
                      </Button>
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        ) : null}
      </div>

      <GlassDialog
        open={installTarget !== null}
        onOpenChange={(open) => {
          if (!open) {
            setInstallTarget(null);
            setCopiedCmd(false);
          }
        }}
      >
        <GlassDialogContent className="bot-dialog">
          <div className="ui-dialog-header">
            <GlassDialogTitle className="ui-dialog-title">
              {installTarget
                ? intl.formatMessage(
                    { id: "settings.harness.installTitle", defaultMessage: "Install {name}" },
                    { name: installTarget.name },
                  )
                : ""}
            </GlassDialogTitle>
            <GlassDialogDescription className="ui-dialog-description">
              {installTarget?.auth_hint ??
                intl.formatMessage({
                  id: "settings.harness.installDesc",
                  defaultMessage:
                    "Install the CLI/adapter locally, then refresh to detect it automatically.",
                })}
            </GlassDialogDescription>
          </div>
          {installTarget ? (
            <div className="stack">
              <pre className="harness-install-cmd">
                <code>{installTarget.install_command}</code>
              </pre>
              <div className="cluster row-between">
                <Button
                  variant="secondary"
                  size="sm"
                  onClick={() => {
                    handleCopyCommand(installTarget.install_command);
                  }}
                >
                  {copiedCmd ? (
                    <Check size={14} aria-hidden="true" />
                  ) : (
                    <Copy size={14} aria-hidden="true" />
                  )}
                  <span>
                    {copiedCmd ? (
                      <FormattedMessage id="pages.copied" defaultMessage="Copied" />
                    ) : (
                      <FormattedMessage
                        id="settings.harness.copyCmd"
                        defaultMessage="Copy command"
                      />
                    )}
                  </span>
                </Button>
                <Button
                  variant="primary"
                  size="sm"
                  onClick={() => {
                    setInstallTarget(null);
                    void load();
                  }}
                >
                  <FormattedMessage id="settings.harness.recheck" defaultMessage="Check again" />
                </Button>
              </div>
            </div>
          ) : null}
        </GlassDialogContent>
      </GlassDialog>
    </Card>
  );
}
