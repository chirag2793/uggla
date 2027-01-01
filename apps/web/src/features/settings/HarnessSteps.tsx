import * as React from "react";
import { Check, Copy } from "lucide-react";
import { FormattedMessage } from "react-intl";
import type { HarnessInfo } from "../../api/types";
import { copyText } from "../../components/copyText";
import { Button } from "../../components/ui";

function Command({ command }: { readonly command: string }): React.ReactElement {
  const [copied, setCopied] = React.useState(false);

  React.useEffect(() => {
    if (!copied) return;
    const timer = window.setTimeout(() => {
      setCopied(false);
    }, 1800);
    return () => {
      window.clearTimeout(timer);
    };
  }, [copied]);

  return (
    <div className="stack stack--sm">
      <pre className="harness-install-cmd">
        <code>{command}</code>
      </pre>
      <div>
        <Button
          variant="secondary"
          size="sm"
          onClick={() => {
            void copyText(command).then((ok) => {
              if (ok) setCopied(true);
            });
          }}
        >
          {copied ? <Check size={14} aria-hidden="true" /> : <Copy size={14} aria-hidden="true" />}
          <span>
            {copied ? (
              <FormattedMessage id="pages.copied" defaultMessage="Copied" />
            ) : (
              <FormattedMessage id="settings.harness.copyCmd" defaultMessage="Copy command" />
            )}
          </span>
        </Button>
      </div>
    </div>
  );
}

/** What is left to do. An error stays at the step before "Ready": what is wrong is said above. */
function currentStep(harness: HarnessInfo): number {
  switch (harness.status) {
    case "not_installed":
      return 0;
    case "ready":
    case "in_use":
      return 3;
    case "error":
      return 2;
    default:
      return 1;
  }
}

/**
 * The way to a harness that uses the person's own sign-in: install, sign in, ready. Both commands
 * are only shown. The person runs them in a terminal of their own.
 */
export function HarnessSteps({ harness }: { readonly harness: HarnessInfo }): React.ReactElement {
  const at = currentStep(harness);
  const steps = [
    {
      label: <FormattedMessage id="settings.harness.stepInstall" defaultMessage="Install" />,
      body: (
        <>
          <p className="harness-card__status-text">
            <FormattedMessage
              id="settings.harness.stepInstallHelp"
              defaultMessage="Run this in your own terminal."
            />
          </p>
          <Command command={harness.install_command} />
        </>
      ),
    },
    {
      label: <FormattedMessage id="settings.harness.stepSignIn" defaultMessage="Sign in" />,
      body: (
        <>
          <p className="harness-card__status-text">
            <FormattedMessage
              id="settings.harness.stepSignInHelp"
              defaultMessage="Run this in your own terminal. Uggla never does it for you and never sees your password or token."
            />
          </p>
          <Command command={harness.sign_in_command ?? ""} />
        </>
      ),
    },
    {
      label: <FormattedMessage id="settings.harness.stepReady" defaultMessage="Ready" />,
      body: null,
    },
  ];

  return (
    <div className="stack stack--sm">
      <ol className="harness-steps">
        {steps.map((step, i) => (
          <li key={i} data-done={i < at} {...(i === at ? { "aria-current": "step" as const } : {})}>
            <span>{step.label}</span>{" "}
            {i < at ? (
              <span className="harness-steps__done">
                <Check size={14} aria-hidden="true" />
                <span className="sr-only">
                  <FormattedMessage id="settings.harness.stepDone" defaultMessage="Done" />
                </span>
              </span>
            ) : null}
            {i === at ? step.body : null}
          </li>
        ))}
      </ol>
      <p className="harness-card__status-text">
        <FormattedMessage
          id="settings.harness.ownLoginNote"
          defaultMessage="Uses your own Claude account and its limits. If you signed in with Console or an API key, Anthropic bills you per use."
        />
      </p>
    </div>
  );
}
