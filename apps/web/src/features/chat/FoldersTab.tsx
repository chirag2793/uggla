import * as React from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { FolderOpen } from "lucide-react";
import { FormattedMessage, useIntl } from "react-intl";
import type { LocalPcGrantMode } from "../../api/types";
import { Badge, Banner, Button, Input, Select } from "../../components/ui";
import { formatExplicitTimestamp } from "../../i18n";
import { useUgglaApp } from "../../state/sessionStore";

/**
 * Folders on this computer the bot may use (spec 011). The person chooses each folder and
 * whether the bot may change it; the bot still asks before every action, and Stop sharing
 * ends its access at once, even in the middle of a read or write.
 */
export function FoldersTab({ botId }: { readonly botId: string }): React.ReactElement {
  const intl = useIntl();
  const { api, policyLock, timeZone } = useUgglaApp();
  const queryClient = useQueryClient();
  const [path, setPath] = React.useState("");
  const [mode, setMode] = React.useState<LocalPcGrantMode>("read");
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState<string | null>(null);

  const locked = policyLock?.lock.disable_local_pc === true;
  const enabled = !locked && policyLock?.settings.local_pc_enabled === true;
  const key = ["local-pc-roots", botId];
  const grants = useQuery({
    queryKey: key,
    queryFn: () => api.listLocalPcRoots(botId),
    enabled,
  });
  const active = (grants.data ?? []).filter((g) => g.revoked_at === null);

  const act = async (action: () => Promise<unknown>): Promise<boolean> => {
    setBusy(true);
    setError(null);
    try {
      await action();
      await queryClient.invalidateQueries({ queryKey: key });
      return true;
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not update the shared folders");
      return false;
    } finally {
      setBusy(false);
    }
  };

  if (locked) {
    return (
      <Banner variant="info" role="status">
        <FormattedMessage
          id="folders.locked"
          defaultMessage="Your organisation's policy does not allow sharing folders with bots."
        />
      </Banner>
    );
  }
  if (!enabled) {
    return (
      <p className="bot-panel__empty">
        <FormattedMessage
          id="folders.off"
          defaultMessage="Sharing folders on this computer is off. Turn on Local PC folders in Settings, under Surfaces, to give this bot a folder to work in."
        />
      </p>
    );
  }

  return (
    <div className="stack folders">
      <p className="folders__intro">
        <FormattedMessage
          id="folders.intro"
          defaultMessage="This bot can use only the folders below. It asks before every action, and asks one file at a time before replacing or deleting anything."
        />
      </p>

      {grants.isLoading ? (
        <p className="bot-panel__empty">
          <FormattedMessage id="common.loading" defaultMessage="Loading..." />
        </p>
      ) : active.length === 0 ? (
        <p className="bot-panel__empty">
          <FormattedMessage id="folders.none" defaultMessage="No folders shared yet." />
        </p>
      ) : (
        <ul
          className="bot-panel__list"
          aria-label={intl.formatMessage({
            id: "folders.listLabel",
            defaultMessage: "Shared folders",
          })}
        >
          {active.map((grant) => (
            <li key={grant.id} className="folders__row">
              <FolderOpen size={16} aria-hidden="true" />
              <span className="folders__path">
                <code>{grant.canonical_root}</code>
                <span className="bot-panel__row-meta">
                  {formatExplicitTimestamp(grant.created_at, timeZone, intl.locale)}
                </span>
              </span>
              <Badge variant={grant.mode === "read_write" ? "warning" : "neutral"}>
                {grant.mode === "read_write" ? (
                  <FormattedMessage id="folders.readWrite" defaultMessage="Can change files" />
                ) : (
                  <FormattedMessage id="folders.readOnly" defaultMessage="Read only" />
                )}
              </Badge>
              <Button
                variant="secondary"
                size="sm"
                disabled={busy}
                onClick={() => void act(() => api.revokeLocalPcRoot(botId, grant.id))}
              >
                <FormattedMessage id="folders.stop" defaultMessage="Stop sharing" />
              </Button>
            </li>
          ))}
        </ul>
      )}

      <form
        className="folders__add"
        onSubmit={(event) => {
          event.preventDefault();
          const trimmed = path.trim();
          if (!trimmed) {
            return;
          }
          void act(() => api.grantLocalPcRoot(botId, trimmed, mode)).then((ok) => {
            if (ok) {
              setPath("");
            }
          });
        }}
      >
        <Input
          label={intl.formatMessage({ id: "folders.pathLabel", defaultMessage: "Folder" })}
          placeholder="/home/you/projects/my-app"
          value={path}
          onChange={(event) => {
            setPath(event.target.value);
          }}
          hint={intl.formatMessage({
            id: "folders.pathHint",
            defaultMessage:
              "The full path of a folder on this computer. Not your whole disk or home folder.",
          })}
        />
        <Select
          label={intl.formatMessage({ id: "folders.modeLabel", defaultMessage: "Access" })}
          value={mode}
          onValueChange={(value) => {
            setMode(value === "read_write" ? "read_write" : "read");
          }}
          options={[
            {
              value: "read",
              label: intl.formatMessage({ id: "folders.readOnly", defaultMessage: "Read only" }),
            },
            {
              value: "read_write",
              label: intl.formatMessage({
                id: "folders.readWrite",
                defaultMessage: "Can change files",
              }),
            },
          ]}
        />
        <Button type="submit" disabled={busy || path.trim() === ""}>
          <FormattedMessage id="folders.share" defaultMessage="Share folder" />
        </Button>
      </form>

      {error !== null ? (
        <Banner variant="danger" role="alert">
          {error}
        </Banner>
      ) : null}
    </div>
  );
}
