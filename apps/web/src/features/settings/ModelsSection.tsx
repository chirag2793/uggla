import * as React from "react";
import { FormattedMessage, useIntl } from "react-intl";
import type { ModelsView } from "../../api/types";
import { Badge, Banner, Button, Card, Skeleton } from "../../components/ui";
import { announceModelsChanged } from "../../state/modelsChanged";
import { useUgglaApp } from "../../state/sessionStore";

/** The provider this server talks to and the models it reported. */
export function ModelsSection(): React.ReactElement {
  const intl = useIntl();
  const { api } = useUgglaApp();
  const [view, setView] = React.useState<ModelsView | null>(null);
  const [failed, setFailed] = React.useState(false);
  const [busy, setBusy] = React.useState(false);

  const load = React.useCallback(
    (refresh: boolean) => {
      setBusy(true);
      api
        .listModels(refresh)
        .then((next) => {
          setView(next);
          setFailed(false);
          if (refresh) {
            announceModelsChanged();
          }
        })
        .catch(() => {
          setFailed(true);
        })
        .finally(() => {
          setBusy(false);
        });
    },
    [api],
  );

  React.useEffect(() => {
    load(false);
  }, [load]);

  return (
    <Card
      title={intl.formatMessage({ id: "settings.modelsTitle", defaultMessage: "Models" })}
      description={intl.formatMessage({
        id: "settings.modelsDescription",
        defaultMessage: "Found by asking your provider. Each bot picks one in its own settings.",
      })}
      headerActions={
        <Button
          variant="secondary"
          size="sm"
          disabled={busy}
          onClick={() => {
            load(true);
          }}
        >
          <FormattedMessage id="settings.modelsRefresh" defaultMessage="Detect again" />
        </Button>
      }
    >
      {failed ? (
        <Banner variant="danger" role="alert">
          <FormattedMessage
            id="settings.modelsFailed"
            defaultMessage="Could not ask the provider for its models."
          />
        </Banner>
      ) : null}
      {view === null && !failed ? (
        <div className="stack" role="status">
          <span className="sr-only">
            <FormattedMessage id="common.loading" defaultMessage="Loading..." />
          </span>
          <Skeleton width="30%" />
          <Skeleton width="60%" height="2.5rem" />
        </div>
      ) : null}
      {view !== null ? (
        <div className="stack">
          <p>
            <FormattedMessage
              id="settings.modelsProvider"
              defaultMessage="Provider: {provider}"
              values={{ provider: view.provider !== "" ? view.provider : "—" }}
            />
          </p>
          {view.models.length === 0 ? (
            <p>
              <FormattedMessage
                id="settings.modelsNone"
                defaultMessage="The provider did not list any models. Type a model name in a bot's settings."
              />
            </p>
          ) : (
            <ul className="settings__chips">
              {view.models.map((model) => (
                <li key={model.id} className="settings__chip">
                  <strong>{model.id}</strong>
                  {model.id === view.default_model ? (
                    <Badge variant="info">
                      <FormattedMessage id="settings.modelsDefault" defaultMessage="Default" />
                    </Badge>
                  ) : null}
                </li>
              ))}
            </ul>
          )}
        </div>
      ) : null}
    </Card>
  );
}
