import * as React from "react";
import { FormattedMessage, useIntl } from "react-intl";
import type { BotDigest } from "../../api/client";
import type { BotRecord } from "../../api/types";
import { Button, Card, Select } from "../../components/ui";
import { useUgglaApp } from "../../state/sessionStore";

// The text is the key: the message has two of these.
const strong = (chunks: React.ReactNode[]): React.ReactElement => (
  <strong key={chunks.filter((c) => typeof c === "string").join("")}>{chunks}</strong>
);

/** "What I did today" for one bot, sent to your channels on request. */
export function DigestCard(): React.ReactElement {
  const { api } = useUgglaApp();
  const intl = useIntl();
  const [bots, setBots] = React.useState<readonly BotRecord[]>([]);
  const [botId, setBotId] = React.useState("");
  const [digest, setDigest] = React.useState<BotDigest | null>(null);
  const [status, setStatus] = React.useState<string | null>(null);

  React.useEffect(() => {
    void api.listBots().then((next) => {
      setBots(next);
      setBotId((current) => current || (next[0]?.id ?? ""));
    });
  }, [api]);

  React.useEffect(() => {
    if (!botId) return;
    let stopped = false;
    void api.getBotDigest(botId).then((d) => {
      if (!stopped) setDigest(d);
    });
    return () => {
      stopped = true;
    };
  }, [api, botId]);

  return (
    <Card
      as="section"
      title={intl.formatMessage({ id: "digest.title", defaultMessage: "What I did today" })}
    >
      <div className="stack">
        <div className="digest__bot">
          <Select
            label={intl.formatMessage({ id: "digest.botLabel", defaultMessage: "Bot" })}
            options={bots.map((b) => ({ value: b.id, label: b.name }))}
            value={botId}
            onValueChange={setBotId}
          />
        </div>
        {digest ? (
          <div className="stack digest__body" data-testid="digest">
            <p className="digest__line">
              <FormattedMessage
                id="digest.summary"
                defaultMessage="<strong>{runs, plural, one {# run} other {# runs}}</strong> ({succeeded} finished, {failed} failed), <strong>{toolCalls, plural, one {# tool call} other {# tool calls}}</strong>, spend EUR {cost} in the last 24 hours."
                values={{
                  strong,
                  runs: digest.runs,
                  succeeded: digest.runs_succeeded,
                  failed: digest.runs_failed,
                  toolCalls: digest.tool_calls,
                  cost: (digest.cost_micro_eur / 1_000_000).toFixed(2),
                }}
              />
            </p>
            {digest.conversations.length > 0 ? (
              <p className="digest__line">
                <FormattedMessage
                  id="digest.chats"
                  defaultMessage="Chats: {chats}"
                  values={{ chats: digest.conversations.slice(0, 8).join("; ") }}
                />
              </p>
            ) : null}
            {digest.tasks.length > 0 ? (
              <ul className="digest__tasks">
                {digest.tasks.map((t) => (
                  <li key={t.title}>
                    {t.waiting_on ? (
                      <FormattedMessage
                        id="digest.taskWaiting"
                        defaultMessage={'Task "{title}": {status} (waiting on {waitingOn})'}
                        values={{ title: t.title, status: t.status, waitingOn: t.waiting_on }}
                      />
                    ) : (
                      <FormattedMessage
                        id="digest.task"
                        defaultMessage={'Task "{title}": {status}'}
                        values={{ title: t.title, status: t.status }}
                      />
                    )}
                  </li>
                ))}
              </ul>
            ) : null}
            <p className="ui-field__hint">
              <FormattedMessage
                id="digest.undoHint"
                defaultMessage="File changes are listed on each run's steps with an Undo button that restores the file as it was before the write."
              />
            </p>
          </div>
        ) : null}
        <div>
          <Button
            variant="secondary"
            disabled={!botId}
            onClick={() => {
              void api
                .sendBotDigest(botId)
                .then((res) => {
                  setStatus(
                    intl.formatMessage(
                      { id: "digest.sent", defaultMessage: "Digest sent to: {targets}" },
                      { targets: res.delivered.join(", ") },
                    ),
                  );
                })
                .catch((e: unknown) => {
                  setStatus(
                    e instanceof Error
                      ? e.message
                      : intl.formatMessage({
                          id: "digest.sendFailed",
                          defaultMessage: "Could not send the digest.",
                        }),
                  );
                });
            }}
          >
            <FormattedMessage id="digest.send" defaultMessage="Send digest to my channels" />
          </Button>
        </div>
        {status ? <p role="status">{status}</p> : null}
      </div>
    </Card>
  );
}
