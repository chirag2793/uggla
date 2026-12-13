import * as React from "react";
import type { BotDigest } from "../../api/client";
import type { BotRecord } from "../../api/types";
import { Button, Card, Select } from "../../components/ui";
import { useUgglaApp } from "../../state/sessionStore";

/** "What I did today" for one bot, sent to your channels on request. */
export function DigestCard(): React.ReactElement {
  const { api } = useUgglaApp();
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
    <Card>
      <h2 className="font-semibold">What I did today</h2>
      <Select
        label="Bot"
        options={bots.map((b) => ({ value: b.id, label: b.name }))}
        value={botId}
        onValueChange={setBotId}
      />
      {digest ? (
        <div data-testid="digest">
          <p>
            <strong>{digest.runs}</strong> runs ({digest.runs_succeeded} finished,{" "}
            {digest.runs_failed} failed), <strong>{digest.tool_calls}</strong> tool calls, spend EUR{" "}
            {(digest.cost_micro_eur / 1_000_000).toFixed(2)} in the last 24 hours.
          </p>
          {digest.conversations.length > 0 ? (
            <p>Chats: {digest.conversations.slice(0, 8).join("; ")}</p>
          ) : null}
          <ul>
            {digest.tasks.map((t) => (
              <li key={t.title}>
                Task "{t.title}": {t.status}
                {t.waiting_on ? " (waiting on " + t.waiting_on + ")" : ""}
              </li>
            ))}
          </ul>
          <p>
            File changes are listed on each run's steps with an Undo button that restores the file
            as it was before the write.
          </p>
        </div>
      ) : null}
      <Button
        variant="secondary"
        disabled={!botId}
        onClick={() => {
          void api.sendBotDigest(botId).then((res) => {
            setStatus("Digest sent to: " + res.delivered.join(", "));
          });
        }}
      >
        Send digest to my channels
      </Button>
      {status ? <p role="status">{status}</p> : null}
    </Card>
  );
}
