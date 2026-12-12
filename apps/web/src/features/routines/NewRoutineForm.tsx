import * as React from "react";
import { FormattedMessage, useIntl } from "react-intl";
import type { SchedulePreview } from "../../api/client";
import type { BotRecord, RoutineView } from "../../api/types";
import { Banner, Button, Card, Input, Select, Textarea } from "../../components/ui";
import { formatExplicitTimestamp } from "../../i18n";
import { useUgglaApp } from "../../state/sessionStore";

/** How long typing must pause before the schedule is previewed. */
const PREVIEW_DELAY_MS = 400;

function message(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

/**
 * Creates a routine: a name, the bot that runs it, what to do, and when, written in plain English
 * ("every weekday at 9am") or as cron. The server previews how it understood the schedule and the
 * next runs before anything is saved.
 */
export function NewRoutineForm({
  onCreated,
  onCancel,
}: {
  readonly onCreated: (routine: RoutineView) => void;
  readonly onCancel: () => void;
}): React.ReactElement {
  const intl = useIntl();
  const { api, timeZone } = useUgglaApp();
  const [bots, setBots] = React.useState<readonly BotRecord[]>([]);
  const [name, setName] = React.useState("");
  const [botId, setBotId] = React.useState("");
  const [prompt, setPrompt] = React.useState("");
  const [when, setWhen] = React.useState("");
  const [preview, setPreview] = React.useState<SchedulePreview | null>(null);
  const [previewError, setPreviewError] = React.useState<string | null>(null);
  const [error, setError] = React.useState<string | null>(null);
  const [saving, setSaving] = React.useState(false);

  React.useEffect(() => {
    let stopped = false;
    api
      .listBots()
      .then((next) => {
        if (stopped) return;
        setBots(next);
        setBotId((current) => current || (next[0]?.id ?? ""));
      })
      .catch((err: unknown) => {
        if (!stopped) setError(message(err));
      });
    return () => {
      stopped = true;
    };
  }, [api]);

  React.useEffect(() => {
    const text = when.trim();
    if (text.length === 0) {
      setPreview(null);
      setPreviewError(null);
      return;
    }
    let stopped = false;
    const timer = setTimeout(() => {
      api
        .previewRoutineSchedule(text, timeZone)
        .then((next) => {
          if (stopped) return;
          setPreview(next);
          setPreviewError(null);
        })
        .catch(() => {
          if (stopped) return;
          setPreview(null);
          setPreviewError(
            intl.formatMessage({
              id: "routines.new.whenUnknown",
              defaultMessage:
                'Not understood yet. Try "every weekday at 9am", "every Monday at 17:00" or a cron line.',
            }),
          );
        });
    }, PREVIEW_DELAY_MS);
    return () => {
      stopped = true;
      clearTimeout(timer);
    };
  }, [api, intl, timeZone, when]);

  const ready =
    name.trim().length > 0 && botId !== "" && prompt.trim().length > 0 && preview !== null;

  const submit = (event: React.SyntheticEvent): void => {
    event.preventDefault();
    if (!ready) return;
    setSaving(true);
    setError(null);
    api
      .createRoutine({
        bot_id: botId,
        name: name.trim(),
        prompt: prompt.trim(),
        trigger: { kind: "cron", when: when.trim() },
        tz: timeZone,
      })
      .then(onCreated)
      .catch((err: unknown) => {
        setError(message(err));
      })
      .finally(() => {
        setSaving(false);
      });
  };

  return (
    <Card className="routine-form">
      <form className="stack" onSubmit={submit} aria-labelledby="routine-form-heading">
        <h2 id="routine-form-heading" style={{ margin: 0 }}>
          <FormattedMessage id="routines.new.title" defaultMessage="New routine" />
        </h2>
        {error !== null ? (
          <Banner variant="danger" role="alert">
            {error}
          </Banner>
        ) : null}
        <Input
          label={intl.formatMessage({ id: "routines.new.name", defaultMessage: "Name" })}
          placeholder={intl.formatMessage({
            id: "routines.new.namePlaceholder",
            defaultMessage: "Morning news digest",
          })}
          value={name}
          maxLength={120}
          onChange={(e) => {
            setName(e.target.value);
          }}
        />
        <Select
          label={intl.formatMessage({ id: "routines.new.bot", defaultMessage: "Bot" })}
          options={bots.map((bot) => ({ value: bot.id, label: bot.name }))}
          value={botId}
          onValueChange={setBotId}
        />
        <Textarea
          label={intl.formatMessage({
            id: "routines.new.prompt",
            defaultMessage: "What should the bot do?",
          })}
          placeholder={intl.formatMessage({
            id: "routines.new.promptPlaceholder",
            defaultMessage: "Summarise yesterday's chats and list anything waiting on me.",
          })}
          rows={3}
          value={prompt}
          onChange={(e) => {
            setPrompt(e.target.value);
          }}
        />
        <Input
          label={intl.formatMessage({ id: "routines.new.when", defaultMessage: "When" })}
          hint={intl.formatMessage(
            {
              id: "routines.new.whenHint",
              defaultMessage: "Plain English or cron. Times are in {timeZone}.",
            },
            { timeZone },
          )}
          placeholder={intl.formatMessage({
            id: "routines.new.whenPlaceholder",
            defaultMessage: "every weekday at 9am",
          })}
          value={when}
          {...(previewError !== null ? { error: previewError } : {})}
          onChange={(e) => {
            setWhen(e.target.value);
          }}
        />
        {preview !== null ? (
          <div className="routine-form__preview" aria-live="polite">
            <strong>
              <FormattedMessage
                id="routines.new.understood"
                defaultMessage="Runs {description}"
                values={{ description: preview.description }}
              />
            </strong>{" "}
            <code>{preview.cron}</code>
            <div>
              <FormattedMessage id="routines.new.nextRuns" defaultMessage="Next runs:" />
              <ul>
                {preview.next_runs.map((iso) => (
                  <li key={iso}>{formatExplicitTimestamp(iso, timeZone)}</li>
                ))}
              </ul>
            </div>
          </div>
        ) : null}
        <div className="cluster" style={{ justifyContent: "flex-end" }}>
          <Button type="button" variant="ghost" size="sm" onClick={onCancel}>
            <FormattedMessage id="routines.new.cancel" defaultMessage="Cancel" />
          </Button>
          <Button type="submit" variant="primary" size="sm" disabled={!ready || saving}>
            <FormattedMessage id="routines.new.create" defaultMessage="Create routine" />
          </Button>
        </div>
      </form>
    </Card>
  );
}
