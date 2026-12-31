import * as React from "react";
import { FormattedMessage } from "react-intl";
import { AppLink, Banner } from "../../components/ui";
import { useUgglaApp } from "../../state/sessionStore";

/** Shown in the chat until a model provider and key have been chosen, which a fresh install has
 * not, so the first message does not fail for a reason the person cannot see. */
export function ModelKeyNudge(): React.ReactElement | null {
  const { api, session } = useUgglaApp();
  const [missing, setMissing] = React.useState(false);
  const signedIn = session?.authenticated === true;

  React.useEffect(() => {
    if (!signedIn) {
      return;
    }
    let cancelled = false;
    api
      .getModelSettings()
      .then((s) => {
        if (!cancelled) {
          setMissing(s.source === "none");
        }
      })
      .catch(() => {
        // No such page on this server: nothing to nudge about.
      });
    return () => {
      cancelled = true;
    };
  }, [api, signedIn]);

  if (!missing) {
    return null;
  }
  return (
    <Banner variant="warning" role="status" data-testid="model-key-nudge">
      <FormattedMessage
        id="chat.addModelKey"
        defaultMessage="Your bots need a model before they can answer. <link>Add your API key</link>"
        values={{
          link: (chunks) => (
            <AppLink key="link" to="/settings?section=models">
              {chunks}
            </AppLink>
          ),
        }}
      />
    </Banner>
  );
}
