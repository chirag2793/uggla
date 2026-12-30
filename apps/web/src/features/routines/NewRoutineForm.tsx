import * as React from "react";
import { FormattedMessage, useIntl } from "react-intl";
import type {
  CreateRoutineReq,
  RoutineOutcome,
  RoutineWebhookInfo,
  SchedulePreview,
} from "../../api/client";
import type { BotRecord, RoutineOutputField, RoutineView } from "../../api/types";
import { copyText } from "../../components/copyText";
import { Banner, Button, Card, Input, Select, Switch, Textarea } from "../../components/ui";
import { formatExplicitTimestamp } from "../../i18n";
import { useUgglaApp } from "../../state/sessionStore";

type Kind = "schedule" | "webhook" | "event" | "after";
type FieldType = RoutineOutputField["type"];

const OUTCOMES: readonly RoutineOutcome[] = ["success", "failure", "always"];
const KINDS: readonly Kind[] = ["schedule", "webhook", "event", "after"];
const FIELD_TYPES: readonly FieldType[] = ["text", "number", "yes_no", "list"];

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
  routines,
  onCreated,
  onCancel,
}: {
  /** The routines a new one can start after. */
  readonly routines: readonly RoutineView[];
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
  const [kind, setKind] = React.useState<Kind>("schedule");
  const [connector, setConnector] = React.useState("github");
  const [upstream, setUpstream] = React.useState<readonly string[]>([]);
  const [outcome, setOutcome] = React.useState<RoutineOutcome>("success");
  const [join, setJoin] = React.useState<"any" | "all">("any");
  const [quiet, setQuiet] = React.useState(false);
  const [output, setOutput] = React.useState<readonly RoutineOutputField[]>([]);
  const [created, setCreated] = React.useState<{
    routine: RoutineView;
    hook: RoutineWebhookInfo;
  } | null>(null);
  const [showSecret, setShowSecret] = React.useState(false);
  const [copyNote, setCopyNote] = React.useState("");
  const copy = async (text: string): Promise<void> => {
    setCopyNote(
      (await copyText(text)) ? "Copied." : "Couldn't copy. Select the text and copy it yourself.",
    );
  };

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
    name.trim().length > 0 &&
    botId !== "" &&
    prompt.trim().length > 0 &&
    output.every((f) => /^[a-z0-9_]+$/.test(f.name)) &&
    (kind !== "schedule" || preview !== null) &&
    (kind !== "after" || upstream.length > 0);

  const trigger = (): CreateRoutineReq["trigger"] => {
    switch (kind) {
      case "schedule":
        return { kind: "cron", when: when.trim() };
      case "webhook":
        return { kind: "webhook" };
      case "event":
        return { kind: "event", connector };
      case "after":
        return { kind: "after", routines: upstream, when: outcome, join };
    }
  };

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
        trigger: {
          ...trigger(),
          ...(quiet ? { quiet } : {}),
          ...(output.length > 0 ? { output } : {}),
        },
        tz: timeZone,
      })
      .then(async (routine) => {
        if (kind === "webhook") {
          setCreated({ routine, hook: await api.getRoutineWebhook(routine.id) });
        } else {
          onCreated(routine);
        }
      })
      .catch((err: unknown) => {
        setError(message(err));
      })
      .finally(() => {
        setSaving(false);
      });
  };

  if (created) {
    const url = api.apiOrigin() + created.hook.path;
    const curl =
      'BODY=\'{"hello":"world"}\'; TS=$(date +%s); ID=$(uuidgen); ' +
      'SIG=$(printf \'v2:%s:%s:%s\' "$TS" "$ID" "$BODY" | openssl dgst -sha256 -hmac "$SECRET" | cut -d\' \' -f2); ' +
      "curl -X POST " +
      url +
      ' -H "x-uggla-timestamp: $TS" -H "x-uggla-signature: sha256=$SIG" ' +
      '-H "x-uggla-delivery: $ID" -d "$BODY"';
    return (
      <Card className="routine-form" data-testid="webhook-created">
        <div className="stack">
          <h2 style={{ margin: 0 }}>Webhook ready</h2>
          <p style={{ margin: 0 }}>
            POST to this URL, signed with the secret, and "{created.routine.name}" runs with the
            request body as untrusted input.
          </p>
          <div className="cluster">
            <code data-testid="webhook-url">{url}</code>
            <Button size="sm" variant="ghost" onClick={() => void copy(url)}>
              Copy URL
            </Button>
          </div>
          <div className="cluster">
            <code data-testid="webhook-secret">
              {showSecret ? created.hook.secret : "•".repeat(24)}
            </code>
            <Button
              size="sm"
              variant="ghost"
              onClick={() => {
                setShowSecret(!showSecret);
              }}
            >
              {showSecret ? "Hide secret" : "Show secret"}
            </Button>
            <Button size="sm" variant="ghost" onClick={() => void copy(created.hook.secret)}>
              Copy secret
            </Button>
          </div>
          <p role="status">{copyNote}</p>
          <details>
            <summary>Example with curl (set SECRET first)</summary>
            <pre style={{ whiteSpace: "pre-wrap" }}>{curl}</pre>
          </details>
          <div className="cluster" style={{ justifyContent: "flex-end" }}>
            <Button
              size="sm"
              variant="primary"
              onClick={() => {
                onCreated(created.routine);
              }}
            >
              Done
            </Button>
          </div>
        </div>
      </Card>
    );
  }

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
        <Select
          label="Runs"
          options={[
            { value: "schedule", label: "On a schedule" },
            { value: "webhook", label: "When a webhook is called" },
            { value: "event", label: "When a connector event happens" },
            ...(routines.length > 0
              ? [
                  {
                    value: "after",
                    label: intl.formatMessage({
                      id: "routines.new.after",
                      defaultMessage: "After another routine",
                    }),
                  },
                ]
              : []),
          ]}
          value={kind}
          onValueChange={(v) => {
            setKind(KINDS.find((k) => k === v) ?? "schedule");
          }}
        />
        {kind === "event" ? (
          <Select
            label="Connector"
            options={[
              { value: "github", label: "GitHub: new issue or PR activity" },
              { value: "slack", label: "Slack: new message" },
              { value: "gmail", label: "Gmail: new email" },
            ]}
            value={connector}
            onValueChange={setConnector}
          />
        ) : null}
        {kind === "webhook" ? (
          <p style={{ margin: 0 }}>
            A private URL and signing secret are shown after the routine is created.
          </p>
        ) : null}
        {kind === "schedule" ? (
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
        ) : null}
        {kind === "schedule" && preview !== null ? (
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
        {kind === "after" ? (
          <fieldset className="stack routine-form__after">
            <legend>
              <FormattedMessage id="routines.new.afterWhich" defaultMessage="Which routines?" />
            </legend>
            {routines.map((r) => (
              <Switch
                key={r.id}
                label={r.name}
                checked={upstream.includes(r.id)}
                onCheckedChange={(on) => {
                  setUpstream((now) => (on ? [...now, r.id] : now.filter((id) => id !== r.id)));
                }}
              />
            ))}
            <Select
              label={intl.formatMessage({
                id: "routines.new.outcome",
                defaultMessage: "Start it when the earlier run",
              })}
              options={[
                {
                  value: "success",
                  label: intl.formatMessage({
                    id: "routines.new.outcomeSuccess",
                    defaultMessage: "finishes with something to report",
                  }),
                },
                {
                  value: "failure",
                  label: intl.formatMessage({
                    id: "routines.new.outcomeFailure",
                    defaultMessage: "fails",
                  }),
                },
                {
                  value: "always",
                  label: intl.formatMessage({
                    id: "routines.new.outcomeAlways",
                    defaultMessage: "ends, whatever happened",
                  }),
                },
              ]}
              value={outcome}
              onValueChange={(v) => {
                setOutcome(OUTCOMES.find((o) => o === v) ?? "success");
              }}
            />
            {upstream.length > 1 ? (
              <Select
                label={intl.formatMessage({
                  id: "routines.new.join",
                  defaultMessage: "With more than one",
                })}
                options={[
                  {
                    value: "any",
                    label: intl.formatMessage({
                      id: "routines.new.joinAny",
                      defaultMessage: "start after each of them",
                    }),
                  },
                  {
                    value: "all",
                    label: intl.formatMessage({
                      id: "routines.new.joinAll",
                      defaultMessage: "wait for all of them",
                    }),
                  },
                ]}
                value={join}
                onValueChange={(v) => {
                  setJoin(v === "all" ? "all" : "any");
                }}
              />
            ) : null}
          </fieldset>
        ) : null}
        <Switch
          label={intl.formatMessage({
            id: "routines.new.quiet",
            defaultMessage: "Stay quiet when there is nothing to report",
          })}
          checked={quiet}
          onCheckedChange={setQuiet}
        />
        <details>
          <summary>
            <FormattedMessage
              id="routines.new.output"
              defaultMessage="Fields for the next routine (optional)"
            />
          </summary>
          <div className="stack">
            <p>
              <FormattedMessage
                id="routines.new.outputAbout"
                defaultMessage="A routine that starts after this one reads its answer. Name fields here to hand over exact values instead, checked before the next one starts."
              />
            </p>
            {output.map((field, index) => (
              <div className="cluster" key={index}>
                <Input
                  label={intl.formatMessage(
                    { id: "routines.new.fieldName", defaultMessage: "Name of field {number}" },
                    { number: index + 1 },
                  )}
                  value={field.name}
                  maxLength={40}
                  onChange={(e) => {
                    const name = e.target.value.toLowerCase().replace(/[\s-]+/g, "_");
                    setOutput((all) => all.map((f, i) => (i === index ? { ...f, name } : f)));
                  }}
                />
                <Select
                  label={intl.formatMessage(
                    { id: "routines.new.fieldType", defaultMessage: "Type of field {number}" },
                    { number: index + 1 },
                  )}
                  options={[
                    {
                      value: "text",
                      label: intl.formatMessage({
                        id: "routines.new.typeText",
                        defaultMessage: "Text",
                      }),
                    },
                    {
                      value: "number",
                      label: intl.formatMessage({
                        id: "routines.new.typeNumber",
                        defaultMessage: "Number",
                      }),
                    },
                    {
                      value: "yes_no",
                      label: intl.formatMessage({
                        id: "routines.new.typeYesNo",
                        defaultMessage: "Yes or no",
                      }),
                    },
                    {
                      value: "list",
                      label: intl.formatMessage({
                        id: "routines.new.typeList",
                        defaultMessage: "List",
                      }),
                    },
                  ]}
                  value={field.type}
                  onValueChange={(v) => {
                    const type = FIELD_TYPES.find((t) => t === v) ?? "text";
                    setOutput((all) => all.map((f, i) => (i === index ? { ...f, type } : f)));
                  }}
                />
                <Button
                  type="button"
                  size="sm"
                  variant="ghost"
                  onClick={() => {
                    setOutput((all) => all.filter((_, i) => i !== index));
                  }}
                >
                  <FormattedMessage id="routines.new.removeField" defaultMessage="Remove field" />
                </Button>
              </div>
            ))}
            {output.length < 12 ? (
              <Button
                type="button"
                size="sm"
                variant="secondary"
                onClick={() => {
                  setOutput((all) => [...all, { name: "", type: "text" }]);
                }}
              >
                <FormattedMessage id="routines.new.addField" defaultMessage="Add a field" />
              </Button>
            ) : null}
          </div>
        </details>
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
