import * as React from "react";
import { FormattedMessage, useIntl } from "react-intl";
import { ApiError } from "../../api/client";
import type { InterruptedChoice, InterruptedStepView } from "../../api/types";
import { Banner, Button } from "../../components/ui";
import { useUgglaApp } from "../../state/sessionStore";

/**
 * A run that was cut off while it did something that must not simply be done twice, such as
 * sending a message: shows what it was, and lets the person repeat it, skip it or stop.
 * Shows nothing when the run needs attention for another reason.
 */
export function InterruptedStep({ runId }: { readonly runId: string }): React.ReactElement | null {
  const intl = useIntl();
  const { api } = useUgglaApp();
  const [step, setStep] = React.useState<InterruptedStepView | null>(null);
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState<string | null>(null);

  React.useEffect(() => {
    let stopped = false;
    setStep(null);
    setError(null);
    api
      .getInterruptedStep(runId)
      .then((found) => {
        if (!stopped) {
          setStep(found);
        }
      })
      .catch((err: unknown) => {
        // 404: it waits for something else, such as help with a page.
        if (!stopped && !(err instanceof ApiError && err.status === 404)) {
          setError(err instanceof Error ? err.message : String(err));
        }
      });
    return () => {
      stopped = true;
    };
  }, [api, runId]);

  const act = async (work: () => Promise<unknown>): Promise<void> => {
    setBusy(true);
    setError(null);
    try {
      await work();
      setStep(null);
    } catch (err: unknown) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const problem =
    error === null ? null : (
      <Banner variant="danger" role="alert">
        {error}
      </Banner>
    );
  if (step === null) {
    return problem;
  }
  const decide = (choice: InterruptedChoice) => () =>
    void act(() => api.decideInterruptedStep(runId, { step_no: step.step_no, choice }));

  return (
    <section
      className="chat-approval stack"
      aria-label={intl.formatMessage({
        id: "interrupted.region",
        defaultMessage: "Interrupted step",
      })}
    >
      <p>
        <FormattedMessage
          id="interrupted.explain"
          defaultMessage="Uggla stopped while the bot was using {tool}, so it may or may not have taken effect. Check before you repeat it."
          values={{ tool: <code key="tool">{step.tool}</code> }}
        />
      </p>
      <pre className="interrupted__call">{step.arguments}</pre>
      {problem}
      <div className="cluster">
        <Button size="sm" variant="primary" disabled={busy} onClick={decide("skip")}>
          <FormattedMessage id="interrupted.skip" defaultMessage="Go on without repeating it" />
        </Button>
        <Button size="sm" variant="secondary" disabled={busy} onClick={decide("again")}>
          <FormattedMessage id="interrupted.again" defaultMessage="Do it again" />
        </Button>
        <Button
          size="sm"
          variant="ghost"
          disabled={busy}
          onClick={() => void act(() => api.cancelRun(runId))}
        >
          <FormattedMessage id="interrupted.stop" defaultMessage="Stop the run" />
        </Button>
      </div>
    </section>
  );
}
