import * as React from "react";
import { Monitor, Moon } from "lucide-react";
import { FormattedMessage } from "react-intl";
import { Button } from "../../components/ui";
import type { ComputerStatus } from "../../api/types";
import { startVisibleInterval } from "../../state/polling";
import { useUgglaApp } from "../../state/sessionStore";

const POLL_MS = 15_000;

export interface ComputerCardProps {
  readonly botId: string;
  readonly botName: string;
  /** Told when the computer goes from asleep to awake, so the screen can reconnect. */
  readonly onAwake?: () => void;
  /** Told each time the computer's state is known or changes. */
  readonly onStateChange?: (state: ComputerStatus["state"]) => void;
}

/** Says whether the bot's computer is running, and wakes it on request. */
export function ComputerCard({
  botId,
  botName,
  onAwake,
  onStateChange,
}: ComputerCardProps): React.ReactElement | null {
  const { api } = useUgglaApp();
  const [state, setState] = React.useState<ComputerStatus["state"] | null>(null);
  const [rootful, setRootful] = React.useState(false);
  const [waking, setWaking] = React.useState(false);
  const [error, setError] = React.useState<string | null>(null);
  const previous = React.useRef<ComputerStatus["state"] | null>(null);

  React.useEffect(() => {
    let cancelled = false;
    const load = (): Promise<boolean> =>
      api
        .getComputer(botId)
        .then((s) => {
          if (!cancelled) {
            setState(s.state);
            setRootful(s.rootful);
          }
          return true;
        })
        .catch(() => {
          // The next check tries again, later each time it fails; a card that cannot tell stays
          // quiet.
          return false;
        });
    void load();
    const stopPolling = startVisibleInterval(load, POLL_MS, true);
    return () => {
      cancelled = true;
      stopPolling();
    };
  }, [api, botId]);

  React.useEffect(() => {
    if (previous.current === "asleep" && state === "awake") {
      onAwake?.();
    }
    previous.current = state;
    if (state !== null) {
      onStateChange?.(state);
    }
  }, [state, onAwake, onStateChange]);

  if (state === null || state === "unavailable") {
    return null;
  }

  const wake = async (): Promise<void> => {
    setWaking(true);
    setError(null);
    try {
      const next = await api.wakeComputer(botId);
      setState(next.state);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not wake the computer");
    } finally {
      setWaking(false);
    }
  };

  const awake = state === "awake";
  return (
    <div className="computer-card" data-state={state}>
      <span className="computer-card__icon" aria-hidden="true">
        {awake ? <Monitor size={18} /> : <Moon size={18} />}
      </span>
      <div className="computer-card__text">
        <strong>
          <FormattedMessage
            id="liveview.computerOf"
            defaultMessage="{botName}'s computer"
            values={{ botName }}
          />
        </strong>
        <span className="computer-card__state" role="status">
          {awake ? (
            <FormattedMessage id="liveview.awake" defaultMessage="Awake" />
          ) : (
            <FormattedMessage id="liveview.asleep" defaultMessage="Asleep" />
          )}
        </span>
        {rootful ? (
          <span className="computer-card__state">
            <FormattedMessage
              id="liveview.rootful"
              defaultMessage="Docker or Podman runs as root on this machine. If a program broke out of this computer, it would have full access. Rootless mode is safer."
            />
          </span>
        ) : null}
        {error !== null ? <span className="computer-card__error">{error}</span> : null}
      </div>
      {awake ? null : (
        <Button
          variant="primary"
          size="sm"
          disabled={waking}
          onClick={() => {
            void wake();
          }}
        >
          {waking ? (
            <FormattedMessage id="liveview.waking" defaultMessage="Waking..." />
          ) : (
            <FormattedMessage id="liveview.wake" defaultMessage="Wake up" />
          )}
        </Button>
      )}
    </div>
  );
}
