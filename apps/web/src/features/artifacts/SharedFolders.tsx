import * as React from "react";
import { FolderOpen } from "lucide-react";
import { FormattedMessage } from "react-intl";
import type { LocalPcGrant } from "../../api/types";
import { useUgglaApp } from "../../state/sessionStore";

/** The folders on this computer a bot may reach, beside the files it has made. Read only: they
 *  are shared and stopped in the bot's own settings. Shows nothing when sharing is off. */
export function SharedFolders({ botId }: { readonly botId: string }): React.ReactElement | null {
  const { api, policyLock } = useUgglaApp();
  const enabled =
    policyLock?.lock.disable_local_pc !== true && policyLock?.settings.local_pc_enabled === true;
  const [grants, setGrants] = React.useState<readonly LocalPcGrant[]>([]);

  React.useEffect(() => {
    setGrants([]);
    if (!enabled) {
      return;
    }
    let stopped = false;
    api
      .listLocalPcRoots(botId)
      .then((next) => {
        if (!stopped) {
          setGrants(next.filter((g) => g.revoked_at === null));
        }
      })
      .catch(() => {
        // Sharing is a bonus here; the page works without it.
      });
    return () => {
      stopped = true;
    };
  }, [api, botId, enabled]);

  if (grants.length === 0) {
    return null;
  }
  return (
    <section className="work-page__section" aria-label="Shared folders">
      <h2>
        <FormattedMessage id="files.shared" defaultMessage="Shared folders on this computer" />
      </h2>
      <ul className="list-rows">
        {grants.map((g) => (
          <li key={g.id} className="list-row">
            <span className="list-row__tile" data-tone="neutral" aria-hidden="true">
              <FolderOpen size={20} strokeWidth={1.75} />
            </span>
            <span className="list-row__text">
              <span className="list-row__title">{g.canonical_root}</span>
              <span className="list-row__meta">
                {g.mode === "read" ? (
                  <FormattedMessage id="files.sharedRead" defaultMessage="Can read" />
                ) : (
                  <FormattedMessage id="files.sharedWrite" defaultMessage="Can read and change" />
                )}
              </span>
            </span>
          </li>
        ))}
      </ul>
    </section>
  );
}
