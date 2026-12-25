import * as React from "react";
import { FormattedMessage, useIntl } from "react-intl";
import type { BotLearning, BotRecord } from "../../api/types";
import { Banner, Switch } from "../../components/ui";
import { formatExplicitTimestamp } from "../../i18n";
import { useUgglaApp } from "../../state/sessionStore";

/** Lets a bot look back at its work and suggest what to keep. It never keeps anything itself. */
export function LearningSwitch({ bot }: { readonly bot: BotRecord }): React.ReactElement | null {
  const { api, timeZone } = useUgglaApp();
  const intl = useIntl();
  const [learning, setLearning] = React.useState<BotLearning | null>(null);
  const [error, setError] = React.useState<string | null>(null);

  React.useEffect(() => {
    let stopped = false;
    setLearning(null);
    api
      .getBotLearning(bot.id)
      .then((next) => {
        if (!stopped) {
          setLearning(next);
        }
      })
      .catch(() => {
        // An older server has no such setting: the switch is left out.
      });
    return () => {
      stopped = true;
    };
  }, [api, bot.id]);

  if (learning === null) {
    return null;
  }
  const last = learning.last;
  return (
    <div className="stack" data-testid="bot-learning">
      {error !== null ? <Banner variant="danger" role="alert" title={error} /> : null}
      <Switch
        label={intl.formatMessage(
          { id: "skills.learn", defaultMessage: "Let {botName} suggest what to remember" },
          { botName: bot.name },
        )}
        checked={learning.on}
        onCheckedChange={(on) => {
          setError(null);
          api
            .setBotLearning(bot.id, on)
            .then(setLearning)
            .catch((err: unknown) => {
              setError(err instanceof Error ? err.message : String(err));
            });
        }}
      />
      <p>
        <FormattedMessage
          id="skills.learnAbout"
          defaultMessage="After longer work the bot looks back once and suggests facts and skills. Nothing is used until you approve it. This uses a small extra model call."
        />
      </p>
      {learning.on && last !== null ? (
        <p>
          <FormattedMessage
            id="skills.learnLast"
            defaultMessage="Last looked back {when}: {facts, plural, =0 {no facts} one {# fact} other {# facts}}{skill, select, none {} other {, skill “{skill}”}}."
            values={{
              when: formatExplicitTimestamp(last.at, timeZone),
              facts: last.facts,
              skill: last.skill ?? "none",
            }}
          />
          {last.refused === null ? null : (
            <>
              {" "}
              <FormattedMessage
                id="skills.learnRefused"
                defaultMessage="A skill was not put forward because {reason}."
                values={{ reason: last.refused }}
              />
            </>
          )}
        </p>
      ) : null}
    </div>
  );
}
