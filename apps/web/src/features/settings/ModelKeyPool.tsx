import * as React from "react";
import { Plus, ShieldCheck, Trash2 } from "lucide-react";
import { FormattedMessage, useIntl } from "react-intl";
import { ApiError } from "../../api/client";
import type { ModelKeyView, ModelSettingsView, SaveModelResult } from "../../api/types";
import { Badge, Banner, Button, Input, Select } from "../../components/ui";
import { formatExplicitTimestamp } from "../../i18n";
import { useUgglaApp } from "../../state/sessionStore";
import { PROVIDER_LABELS } from "./modelProviders";

export interface ModelKeyPoolProps {
  readonly view: ModelSettingsView;
  readonly onView: (next: ModelSettingsView) => void;
}

/** More keys for the provider in use, and another provider for when none of them can answer. */
export function ModelKeyPool({ view, onView }: ModelKeyPoolProps): React.ReactElement {
  const intl = useIntl();
  const { api, timeZone } = useUgglaApp();
  const [newKey, setNewKey] = React.useState("");
  const [provider, setProvider] = React.useState(view.backup?.provider ?? "openai");
  const [model, setModel] = React.useState(view.backup?.model ?? "");
  const [baseUrl, setBaseUrl] = React.useState(view.backup?.base_url ?? "");
  const [backupKey, setBackupKey] = React.useState("");
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState<string | null>(null);

  const act = async (work: () => Promise<ModelSettingsView | SaveModelResult>): Promise<void> => {
    setBusy(true);
    setError(null);
    try {
      const done = await work();
      if ("settings" in done) {
        onView(done.settings);
        if (done.verified === false) {
          setError(
            done.detail ??
              intl.formatMessage({
                id: "settings.keyRejected",
                defaultMessage: "The provider did not accept this key.",
              }),
          );
        }
      } else {
        onView(done);
      }
      setNewKey("");
      setBackupKey("");
    } catch (err) {
      setError(
        err instanceof ApiError
          ? err.message
          : intl.formatMessage({ id: "error.genericDescription" }),
      );
    } finally {
      setBusy(false);
    }
  };

  const stateBadge = (key: ModelKeyView): React.ReactElement => {
    const when = key.until === null ? "" : formatExplicitTimestamp(key.until, timeZone);
    switch (key.state) {
      case "ready":
        return (
          <Badge variant="success">
            <FormattedMessage id="settings.pool.ready" defaultMessage="Ready" />
          </Badge>
        );
      case "resting":
        return (
          <Badge variant="warning">
            <FormattedMessage
              id="settings.pool.resting"
              defaultMessage="Nearly used up, rests until {when}"
              values={{ when }}
            />
          </Badge>
        );
      case "limited":
        return (
          <Badge variant="warning">
            <FormattedMessage
              id="settings.pool.limited"
              defaultMessage="Rate limit reached, back at {when}"
              values={{ when }}
            />
          </Badge>
        );
      case "rejected":
        return (
          <Badge variant="danger">
            <FormattedMessage
              id="settings.pool.rejected"
              defaultMessage="Not accepted by the provider"
            />
          </Badge>
        );
    }
  };

  const backup = view.backup;
  const backupLabel = backup === null ? "" : (PROVIDER_LABELS[backup.provider] ?? backup.provider);
  const backupBlocked =
    backup !== null && view.residency === "eu" && backup.residency_waiver_at === null;

  return (
    <div className="stack" data-testid="model-key-pool">
      {error !== null ? <Banner variant="danger" role="alert" title={error} /> : null}
      <h3>
        <FormattedMessage id="settings.pool.title" defaultMessage="More keys" />
      </h3>
      <p>
        <FormattedMessage
          id="settings.pool.about"
          defaultMessage="Add more of your own keys for this provider. Uggla moves to the next one shortly before a key reaches its rate limit, and when a key is refused."
        />
      </p>
      <ul className="stack" data-testid="model-keys">
        {view.keys.map((key) => (
          <li key={key.id ?? "first"} className="cluster">
            <span>{key.hint ?? "-"}</span>
            {stateBadge(key)}
            {key.id === null ? null : (
              <Button
                type="button"
                variant="ghost"
                size="sm"
                disabled={busy}
                aria-label={intl.formatMessage(
                  { id: "settings.pool.remove", defaultMessage: "Remove key {hint}" },
                  { hint: key.hint ?? "" },
                )}
                onClick={() => {
                  const { id } = key;
                  if (id !== null) {
                    void act(() => api.removeModelKey(id));
                  }
                }}
              >
                <Trash2 size={16} aria-hidden="true" />
              </Button>
            )}
          </li>
        ))}
      </ul>
      <form
        className="stack"
        noValidate
        onSubmit={(event) => {
          event.preventDefault();
          void act(() => api.addModelKey(newKey));
        }}
      >
        <Input
          id="model-extra-key"
          type="password"
          autoComplete="off"
          label={intl.formatMessage({
            id: "settings.pool.newKey",
            defaultMessage: "Another key",
          })}
          value={newKey}
          onChange={(event) => {
            setNewKey(event.target.value);
          }}
        />
        <div className="cluster">
          <Button type="submit" variant="secondary" disabled={busy || newKey.trim() === ""}>
            <Plus size={16} aria-hidden="true" />
            <FormattedMessage id="settings.pool.add" defaultMessage="Add key" />
          </Button>
        </div>
      </form>

      <h3>
        <FormattedMessage id="settings.backup.title" defaultMessage="Backup provider" />
      </h3>
      <p>
        <FormattedMessage
          id="settings.backup.about"
          defaultMessage="Answers when none of the keys above can. Your bots' messages then go to this provider too."
        />
      </p>
      {backupBlocked ? (
        <Banner
          variant="warning"
          role="status"
          title={intl.formatMessage({
            id: "settings.backup.blockedTitle",
            defaultMessage: "The backup can't be used yet",
          })}
          actions={
            <Button
              type="button"
              variant="secondary"
              size="sm"
              disabled={busy}
              onClick={() => {
                void act(() => api.acceptResidencyWaiver(true));
              }}
            >
              <ShieldCheck size={16} aria-hidden="true" />
              <FormattedMessage id="settings.residencyAccept" defaultMessage="Accept and use it" />
            </Button>
          }
        >
          <FormattedMessage
            id="settings.backup.blockedBody"
            defaultMessage="This server keeps its data in the EU. Uggla can't verify where {provider} stores your conversations or how long it keeps them, so an owner has to accept that first."
            values={{ provider: backupLabel }}
          />
        </Banner>
      ) : null}
      <form
        className="stack"
        noValidate
        onSubmit={(event) => {
          event.preventDefault();
          void act(() =>
            api.saveModelBackup({
              provider,
              model,
              api_key: backupKey,
              base_url:
                provider === "openai-compat" && baseUrl.trim() !== "" ? baseUrl.trim() : null,
            }),
          );
        }}
      >
        <Select
          label={intl.formatMessage({
            id: "settings.backup.service",
            defaultMessage: "Backup service",
          })}
          value={provider}
          onValueChange={setProvider}
          options={view.providers.map((name) => ({
            value: name,
            label: PROVIDER_LABELS[name] ?? name,
          }))}
        />
        {provider === "openai-compat" ? (
          <Input
            id="backup-base-url"
            label={intl.formatMessage({
              id: "settings.keyBaseUrl",
              defaultMessage: "Server address",
            })}
            value={baseUrl}
            onChange={(event) => {
              setBaseUrl(event.target.value);
            }}
          />
        ) : null}
        <Input
          id="backup-model"
          label={intl.formatMessage({
            id: "settings.backup.model",
            defaultMessage: "Backup model",
          })}
          hint={intl.formatMessage({
            id: "settings.backup.modelHint",
            defaultMessage: "The model's id as the provider writes it.",
          })}
          value={model}
          onChange={(event) => {
            setModel(event.target.value);
          }}
        />
        <Input
          id="backup-key"
          type="password"
          autoComplete="off"
          label={intl.formatMessage({
            id: "settings.backup.key",
            defaultMessage: "Backup API key",
          })}
          placeholder={backup?.key_hint ?? undefined}
          value={backupKey}
          onChange={(event) => {
            setBackupKey(event.target.value);
          }}
        />
        <div className="cluster">
          <Button type="submit" variant="secondary" disabled={busy || model.trim() === ""}>
            <FormattedMessage id="settings.backup.save" defaultMessage="Save backup" />
          </Button>
          {backup === null ? null : (
            <Button
              type="button"
              variant="ghost"
              disabled={busy}
              onClick={() => {
                void act(() => api.clearModelBackup());
              }}
            >
              <FormattedMessage id="settings.backup.clear" defaultMessage="Remove backup" />
            </Button>
          )}
        </div>
      </form>
    </div>
  );
}
