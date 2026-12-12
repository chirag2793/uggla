import * as React from "react";
import { FormattedMessage, useIntl } from "react-intl";
import type { BotRecord } from "../../api/types";
import { Banner } from "../../components/ui";
import { useUgglaApp } from "../../state/sessionStore";
import { BotAvatar } from "../chat/BotAvatar";

export interface BotPickerProps {
  readonly selectedId: string | null;
  readonly onSelect: (bot: BotRecord) => void;
  /** Called once the bots are known, so a page can tell "no bots" from "still loading". */
  readonly onLoaded?: (bots: readonly BotRecord[]) => void;
  /** Picks the bot chosen when none is; the first bot when left out or when it finds none. */
  readonly chooseDefault?: (bots: readonly BotRecord[]) => Promise<BotRecord | undefined>;
}

/** The organisation's bots as a row of owls to choose from, for the head of a page. A list of
 *  buttons, not a native select, so it follows the app's light and dark themes. The first bot
 *  is chosen when none is. */
export function BotPicker({
  selectedId,
  onSelect,
  onLoaded,
  chooseDefault,
}: BotPickerProps): React.ReactElement {
  const { api } = useUgglaApp();
  const intl = useIntl();
  const [bots, setBots] = React.useState<readonly BotRecord[] | null>(null);
  const [error, setError] = React.useState<string | null>(null);
  const onSelectRef = React.useRef(onSelect);
  onSelectRef.current = onSelect;
  const onLoadedRef = React.useRef(onLoaded);
  onLoadedRef.current = onLoaded;
  const chooseDefaultRef = React.useRef(chooseDefault);
  chooseDefaultRef.current = chooseDefault;

  React.useEffect(() => {
    let stopped = false;
    api
      .listBots()
      .then((next) => {
        if (stopped) {
          return;
        }
        setBots(next);
        onLoadedRef.current?.(next);
        const first = next[0];
        if (selectedId === null && first !== undefined) {
          const choose = chooseDefaultRef.current;
          if (choose === undefined) {
            onSelectRef.current(first);
          } else {
            choose(next)
              .catch(() => undefined)
              .then((chosen) => {
                if (!stopped) {
                  onSelectRef.current(chosen ?? first);
                }
              })
              .catch(() => undefined);
          }
        }
      })
      .catch((err: unknown) => {
        if (!stopped) {
          setError(err instanceof Error ? err.message : String(err));
        }
      });
    return () => {
      stopped = true;
    };
    // The list is loaded once; choosing a bot must not reload it.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [api]);

  if (error !== null) {
    return (
      <Banner variant="danger" role="alert">
        {error}
      </Banner>
    );
  }
  if (bots !== null && bots.length === 0) {
    return (
      <p>
        <FormattedMessage id="botPicker.empty" defaultMessage="Create a bot first." />
      </p>
    );
  }
  return (
    <ul
      className="bot-switch"
      aria-label={intl.formatMessage({ id: "botPicker.label", defaultMessage: "Bots" })}
    >
      {(bots ?? []).map((bot) => (
        <li key={bot.id}>
          <button
            type="button"
            className="bot-switch__item"
            aria-current={bot.id === selectedId ? "true" : undefined}
            onClick={() => {
              // Choosing the bot already shown changes nothing. Callers clear their data
              // when the bot changes, and the same id would never load it again.
              if (bot.id !== selectedId) {
                onSelect(bot);
              }
            }}
          >
            <BotAvatar name={bot.name} config={bot.config} size={24} />
            <span>{bot.name}</span>
          </button>
        </li>
      ))}
    </ul>
  );
}
