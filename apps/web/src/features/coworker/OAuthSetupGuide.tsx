import * as React from "react";
import { copyText } from "../../components/copyText";
import { useUgglaApp } from "../../state/sessionStore";

const CONSOLES: Record<string, { name: string; url: string }> = {
  google: {
    name: "Google Cloud Console",
    url: "https://console.cloud.google.com/apis/credentials",
  },
  slack: { name: "Slack API apps", url: "https://api.slack.com/apps" },
  github: { name: "GitHub developer settings", url: "https://github.com/settings/developers" },
  microsoft: {
    name: "Microsoft Entra app registrations",
    url: "https://entra.microsoft.com/#view/Microsoft_AAD_RegisteredApps",
  },
};

/** The provider a connector signs in with, from its id. */
export function providerOf(connectorId: string): string | null {
  const id = connectorId.toLowerCase();
  if (/google|gmail|drive|calendar|youtube/.test(id)) return "google";
  if (id.includes("slack")) return "slack";
  if (id.includes("github")) return "github";
  if (/microsoft|outlook|teams|onedrive/.test(id)) return "microsoft";
  return null;
}

/**
 * Three steps to connect with your own OAuth app, or one click when the server bundles a
 * client for this provider (UGGLA_OAUTH_<PROVIDER>_CLIENT_ID).
 */
export function OAuthSetupGuide({
  connectorId,
  onUseBundled,
}: {
  readonly connectorId: string;
  readonly onUseBundled: () => void;
}): React.ReactElement {
  const { api } = useUgglaApp();
  const provider = providerOf(connectorId);
  const [bundled, setBundled] = React.useState(false);
  const [copied, setCopied] = React.useState<"no" | "yes" | "failed">("no");
  const redirect = api.apiOrigin() + "/v1/oauth/callback";

  React.useEffect(() => {
    if (!provider) return;
    void api
      .oauthDefaults()
      .then((d) => {
        setBundled(d[provider] === true);
      })
      .catch(() => {
        setBundled(false);
      });
  }, [api, provider]);

  const console = provider ? CONSOLES[provider] : undefined;
  return (
    <div className="oauth-guide stack" data-testid="oauth-guide">
      {bundled ? (
        <p>
          This server has a bundled app for {provider}.{" "}
          <button type="button" className="ui-button ui-button--primary" onClick={onUseBundled}>
            Connect with the bundled app
          </button>
        </p>
      ) : null}
      <ol>
        <li>
          Create an OAuth app
          {console ? (
            <>
              {" "}
              in{" "}
              <a href={console.url} target="_blank" rel="noreferrer">
                {console.name}
              </a>
            </>
          ) : null}
          .
        </li>
        <li>
          Add this redirect URL: <code>{redirect}</code>{" "}
          <button
            type="button"
            className="ui-button ui-button--ghost"
            onClick={() => {
              void copyText(redirect).then((ok) => {
                setCopied(ok ? "yes" : "failed");
              });
            }}
          >
            {copied === "yes" ? "Copied" : copied === "failed" ? "Couldn't copy" : "Copy"}
          </button>
        </li>
        <li>
          Paste the client ID (and secret, if the provider gives one) below and press Connect.
        </li>
      </ol>
    </div>
  );
}
