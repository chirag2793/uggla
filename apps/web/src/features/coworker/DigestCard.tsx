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
    <Card as="section" title="What I did today">
      <div className="stack">
        <div style={{ maxWidth: "22rem" }}>
          <Select
            label="Bot"
            options={bots.map((b) => ({ value: b.id, label: b.name }))}
            value={botId}
            onValueChange={setBotId}
          />
        </div>
        {digest ? (
          <div className="stack" style={{ gap: "var(--space-2)" }} data-testid="digest">
            <p style={{ margin: 0 }}>
              <strong>{digest.runs}</strong> runs ({digest.runs_succeeded} finished,{" "}
              {digest.runs_failed} failed), <strong>{digest.tool_calls}</strong> tool calls, spend
              EUR {(digest.cost_micro_eur / 1_000_000).toFixed(2)} in the last 24 hours.
            </p>
            {digest.conversations.length > 0 ? (
              <p style={{ margin: 0 }}>Chats: {digest.conversations.slice(0, 8).join("; ")}</p>
            ) : null}
            {digest.tasks.length > 0 ? (
              <ul style={{ margin: 0, paddingInlineStart: "var(--space-4)" }}>
                {digest.tasks.map((t) => (
                  <li key={t.title}>
                    Task "{t.title}": {t.status}
                    {t.waiting_on ? " (waiting on " + t.waiting_on + ")" : ""}
                  </li>
                ))}
              </ul>
            ) : null}
            <p className="ui-field__hint">
              File changes are listed on each run's steps with an Undo button that restores the file
              as it was before the write.
            </p>
          </div>
        ) : null}
        <div>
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
        </div>
        {status ? <p role="status">{status}</p> : null}
      </div>
    </Card>
  );
}
