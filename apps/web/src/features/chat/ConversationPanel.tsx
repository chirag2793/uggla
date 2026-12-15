import * as React from "react";
import { Download, GitBranch, Search, Send } from "lucide-react";
import { FormattedMessage, useIntl } from "react-intl";
import {
  GlassDialog,
  GlassDialogContent,
  GlassDialogDescription,
  GlassDialogTitle,
} from "@/components/glassyui/glass-dialog";
import type {
  BotRecord,
  JobForecast,
  MessageView,
  SearchHit,
  SessionRecord,
  TimelineEntry,
} from "../../api/types";
import { Banner, Button, Input, Select, Textarea } from "../../components/ui";
import { formatExplicitTimestamp } from "../../i18n";
import { useUgglaApp } from "../../state/sessionStore";
import { formatCost } from "../tasks/BackgroundTasks";

/**
 * Spec 017: one place for a long conversation. Its summary and notes (both editable), what a
 * typical job costs, every run on a timeline with "branch from before this", hand-over to
 * another bot, export, and search across all conversations.
 */
export interface ConversationPanelProps {
  readonly session: SessionRecord;
  readonly bot: BotRecord;
  readonly bots: readonly BotRecord[];
  readonly onClose: () => void;
  /** Opens a conversation the server just made (a branch or a hand-over). */
  readonly onOpenNew: (session: SessionRecord) => void;
  /** Opens a conversation found by search. Returns false when it is not loaded. */
  readonly onOpenFound: (sessionId: string) => boolean;
}

function errorText(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

/**
 * The last message to keep when branching from before a run: everything older than the run,
 * without the person's message that started it, so they can ask again differently.
 */
export function branchPointBefore(
  messages: readonly MessageView[],
  runCreatedAt: string,
): number | null {
  const before = messages.filter(
    (m) => m.created_at !== undefined && Date.parse(m.created_at) < Date.parse(runCreatedAt),
  );
  while (before.length > 0 && before[before.length - 1]?.role === "user") {
    before.pop();
  }
  const last = before[before.length - 1];
  return last ? last.seq : null;
}

function download(name: string, text: string): void {
  const url = URL.createObjectURL(new Blob([text], { type: "text/markdown;charset=utf-8" }));
  const a = document.createElement("a");
  a.href = url;
  a.download = name;
  document.body.appendChild(a);
  a.click();
  a.remove();
  URL.revokeObjectURL(url);
}

export function ConversationPanel({
  session,
  bot,
  bots,
  onClose,
  onOpenNew,
  onOpenFound,
}: ConversationPanelProps): React.ReactElement {
  const intl = useIntl();
  const { api, timeZone } = useUgglaApp();
  const [summary, setSummary] = React.useState("");
  const [notes, setNotes] = React.useState("");
  const [covers, setCovers] = React.useState(0);
  const [forecast, setForecast] = React.useState<JobForecast | null>(null);
  const [timeline, setTimeline] = React.useState<readonly TimelineEntry[]>([]);
  const [messages, setMessages] = React.useState<readonly MessageView[]>([]);
  const [handTo, setHandTo] = React.useState("");
  const [query, setQuery] = React.useState("");
  const [hits, setHits] = React.useState<readonly SearchHit[] | null>(null);
  const [error, setError] = React.useState<string | null>(null);
  const [saved, setSaved] = React.useState<string | null>(null);

  React.useEffect(() => {
    let stopped = false;
    void Promise.allSettled([
      api.getSessionMemory(session.id),
      api.getBotForecast(bot.id),
      api.getSessionTimeline(session.id),
      api.listMessages(session.id, { after_seq: 0, limit: 200 }),
    ]).then(([memory, fc, tl, msgs]) => {
      if (stopped) {
        return;
      }
      if (memory.status === "fulfilled") {
        setSummary(memory.value.summary ?? "");
        setNotes(memory.value.notes ?? "");
        setCovers(memory.value.summary_covers_seq);
      }
      if (fc.status === "fulfilled") {
        setForecast(fc.value);
      }
      if (tl.status === "fulfilled" && Array.isArray(tl.value)) {
        setTimeline(tl.value);
      }
      if (msgs.status === "fulfilled" && Array.isArray(msgs.value)) {
        setMessages(msgs.value);
      }
    });
    return () => {
      stopped = true;
    };
  }, [api, bot.id, session.id]);

  const run = (work: Promise<void>, done: string): void => {
    setError(null);
    work
      .then(() => {
        setSaved(done);
      })
      .catch((err: unknown) => {
        setError(errorText(err));
      });
  };

  const branchAt = (upToSeq?: number): void => {
    setError(null);
    api
      .branchSession(session.id, upToSeq)
      .then((created) => {
        onOpenNew(created);
        onClose();
      })
      .catch((err: unknown) => {
        setError(errorText(err));
      });
  };

  const others = bots.filter((b) => b.id !== bot.id);

  return (
    <GlassDialog
      open
      onOpenChange={(open) => {
        if (!open) {
          onClose();
        }
      }}
    >
      <GlassDialogContent
        className="ui-dialog-content conversation-panel"
        closeLabel={intl.formatMessage({
          id: "ui.confirmDialog.close",
          defaultMessage: "Close dialog",
        })}
      >
        <div className="ui-dialog-header">
          <GlassDialogTitle className="ui-dialog-title">
            <FormattedMessage id="conversation.title" defaultMessage="This conversation" />
          </GlassDialogTitle>
        </div>
        <GlassDialogDescription className="sr-only">
          <FormattedMessage
            id="conversation.description"
            defaultMessage="Summary, notes, history and actions for this conversation"
          />
        </GlassDialogDescription>
        <div
          className="conversation-panel__body"
          // A scrollable region must be reachable by keyboard.
          // eslint-disable-next-line jsx-a11y/no-noninteractive-tabindex
          tabIndex={0}
        >
          {error !== null ? (
            <Banner variant="danger" role="alert">
              {error}
            </Banner>
          ) : null}
          {saved !== null ? (
            <p role="status" className="conversation-panel__saved">
              {saved}
            </p>
          ) : null}

          {forecast ? (
            <p className="conversation-panel__forecast">
              {forecast.basis === "history" ? (
                <FormattedMessage
                  id="conversation.forecastHistory"
                  defaultMessage="A typical job for {bot} costs about {cost}{minutes, select, none {} other { and takes about {minutes} min}}, from its last {count} jobs."
                  values={{
                    bot: bot.name,
                    cost: formatCost(forecast.estimated_micro_eur, intl.locale),
                    minutes:
                      forecast.typical_minutes === null || forecast.typical_minutes === undefined
                        ? "none"
                        : String(forecast.typical_minutes),
                    count: forecast.sample_count,
                  }}
                />
              ) : (
                <FormattedMessage
                  id="conversation.forecastEstimate"
                  defaultMessage="A job for {bot} is estimated at about {cost}. The estimate gets better after a few jobs."
                  values={{
                    bot: bot.name,
                    cost: formatCost(forecast.estimated_micro_eur, intl.locale),
                  }}
                />
              )}
            </p>
          ) : null}

          <section aria-labelledby="conversation-summary">
            <h3 id="conversation-summary">
              <FormattedMessage id="conversation.summary" defaultMessage="Summary so far" />
            </h3>
            <p className="conversation-panel__hint">
              {covers > 0 ? (
                <FormattedMessage
                  id="conversation.summaryCovers"
                  defaultMessage="Stands in for the first {count} messages when the bot reads this conversation. Edit it to correct what the bot remembers."
                  values={{ count: covers }}
                />
              ) : (
                <FormattedMessage
                  id="conversation.summaryNone"
                  defaultMessage="Written automatically once the conversation gets long."
                />
              )}
            </p>
            <Textarea
              label={intl.formatMessage({
                id: "conversation.summaryLabel",
                defaultMessage: "Summary",
              })}
              hideLabel
              rows={5}
              value={summary}
              onChange={(e) => {
                setSummary(e.target.value);
              }}
            />
            <Button
              variant="secondary"
              size="sm"
              onClick={() => {
                run(
                  api.putSessionSummary(session.id, summary),
                  intl.formatMessage({
                    id: "conversation.summarySaved",
                    defaultMessage: "Summary saved.",
                  }),
                );
              }}
            >
              <FormattedMessage id="conversation.saveSummary" defaultMessage="Save summary" />
            </Button>
          </section>

          <section aria-labelledby="conversation-notes">
            <h3 id="conversation-notes">
              <FormattedMessage id="conversation.notes" defaultMessage="Notes" />
            </h3>
            <p className="conversation-panel__hint">
              <FormattedMessage
                id="conversation.notesHint"
                defaultMessage="Decisions, facts and preferences for this conversation. The bot keeps them up to date and reads them every turn."
              />
            </p>
            <Textarea
              label={intl.formatMessage({
                id: "conversation.notesLabel",
                defaultMessage: "Notes",
              })}
              hideLabel
              rows={5}
              value={notes}
              onChange={(e) => {
                setNotes(e.target.value);
              }}
            />
            <Button
              variant="secondary"
              size="sm"
              onClick={() => {
                run(
                  api.putSessionNotes(session.id, notes),
                  intl.formatMessage({
                    id: "conversation.notesSaved",
                    defaultMessage: "Notes saved.",
                  }),
                );
              }}
            >
              <FormattedMessage id="conversation.saveNotes" defaultMessage="Save notes" />
            </Button>
          </section>

          <section aria-labelledby="conversation-timeline">
            <h3 id="conversation-timeline">
              <FormattedMessage id="conversation.timeline" defaultMessage="Timeline" />
            </h3>
            {timeline.length === 0 ? (
              <p className="conversation-panel__hint">
                <FormattedMessage id="conversation.noRuns" defaultMessage="Nothing has run yet." />
              </p>
            ) : (
              <ol className="conversation-timeline">
                {timeline.map((entry) => {
                  const point = branchPointBefore(messages, entry.created_at);
                  return (
                    <li key={entry.run_id}>
                      <span className="conversation-timeline__when">
                        {formatExplicitTimestamp(entry.created_at, timeZone)}
                      </span>
                      <span>
                        {entry.paused ? (
                          <FormattedMessage id="tasks.paused" defaultMessage="Paused" />
                        ) : (
                          entry.state.replace("_", " ")
                        )}
                        {entry.cost_micro_eur > 0
                          ? ` · ${formatCost(entry.cost_micro_eur, intl.locale)}`
                          : ""}
                        {entry.approvals > 0 ? (
                          <>
                            {" · "}
                            <FormattedMessage
                              id="conversation.approvals"
                              defaultMessage="{count, plural, one {# approval} other {# approvals}}"
                              values={{ count: entry.approvals }}
                            />
                          </>
                        ) : null}
                      </span>
                      {point !== null ? (
                        <Button
                          variant="ghost"
                          size="sm"
                          onClick={() => {
                            branchAt(point);
                          }}
                        >
                          <GitBranch size={14} aria-hidden="true" />
                          <FormattedMessage
                            id="conversation.branchBefore"
                            defaultMessage="Branch from before this"
                          />
                        </Button>
                      ) : null}
                    </li>
                  );
                })}
              </ol>
            )}
          </section>

          <section aria-labelledby="conversation-actions" className="conversation-panel__actions">
            <h3 id="conversation-actions">
              <FormattedMessage id="conversation.actions" defaultMessage="Continue elsewhere" />
            </h3>
            <div className="conversation-panel__row">
              <Button
                variant="secondary"
                size="sm"
                onClick={() => {
                  branchAt();
                }}
              >
                <GitBranch size={14} aria-hidden="true" />
                <FormattedMessage id="conversation.branch" defaultMessage="Branch a copy" />
              </Button>
              <Button
                variant="secondary"
                size="sm"
                onClick={() => {
                  setError(null);
                  api
                    .exportSession(session.id)
                    .then((md) => {
                      download("conversation.md", md);
                    })
                    .catch((err: unknown) => {
                      setError(errorText(err));
                    });
                }}
              >
                <Download size={14} aria-hidden="true" />
                <FormattedMessage id="conversation.export" defaultMessage="Export as Markdown" />
              </Button>
            </div>
            {others.length > 0 ? (
              <div className="conversation-panel__row">
                <Select
                  label={intl.formatMessage({
                    id: "conversation.handoverTo",
                    defaultMessage: "Hand over to",
                  })}
                  options={others.map((b) => ({ value: b.id, label: b.name }))}
                  value={handTo}
                  onValueChange={setHandTo}
                />
                <Button
                  variant="secondary"
                  size="sm"
                  disabled={handTo === ""}
                  onClick={() => {
                    setError(null);
                    api
                      .handoverSession(session.id, handTo)
                      .then((created) => {
                        onOpenNew(created);
                        onClose();
                      })
                      .catch((err: unknown) => {
                        setError(errorText(err));
                      });
                  }}
                >
                  <Send size={14} aria-hidden="true" />
                  <FormattedMessage id="conversation.handover" defaultMessage="Hand over" />
                </Button>
              </div>
            ) : null}
          </section>

          <section aria-labelledby="conversation-search">
            <h3 id="conversation-search">
              <FormattedMessage
                id="conversation.search"
                defaultMessage="Search all conversations"
              />
            </h3>
            <form
              className="conversation-panel__row"
              onSubmit={(e) => {
                e.preventDefault();
                if (query.trim().length < 2) {
                  return;
                }
                setError(null);
                api
                  .searchMessages(query.trim())
                  .then((found) => {
                    setHits(Array.isArray(found) ? found : []);
                  })
                  .catch((err: unknown) => {
                    setError(errorText(err));
                  });
              }}
            >
              <Input
                label={intl.formatMessage({
                  id: "conversation.searchLabel",
                  defaultMessage: "Words to find",
                })}
                hideLabel
                type="search"
                value={query}
                onChange={(e) => {
                  setQuery(e.target.value);
                }}
              />
              <Button type="submit" variant="secondary" size="sm">
                <Search size={14} aria-hidden="true" />
                <FormattedMessage id="conversation.find" defaultMessage="Find" />
              </Button>
            </form>
            {hits !== null ? (
              hits.length === 0 ? (
                <p className="conversation-panel__hint">
                  <FormattedMessage id="conversation.noHits" defaultMessage="Nothing found." />
                </p>
              ) : (
                <ul className="conversation-hits">
                  {hits.map((hit) => (
                    <li key={`${hit.session_id}:${String(hit.seq)}`}>
                      <button
                        type="button"
                        className="conversation-hits__item"
                        onClick={() => {
                          if (onOpenFound(hit.session_id)) {
                            onClose();
                          }
                        }}
                      >
                        <strong>{hit.session_title ?? "—"}</strong>
                        <small>{formatExplicitTimestamp(hit.created_at, timeZone)}</small>
                        <span>{hit.snippet}</span>
                      </button>
                    </li>
                  ))}
                </ul>
              )
            ) : null}
          </section>
        </div>
      </GlassDialogContent>
    </GlassDialog>
  );
}
