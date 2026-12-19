import * as React from "react";
import { FormattedMessage, useIntl } from "react-intl";
import type { BotRecord, MemoryItem } from "../../api/types";
import { Brain, Pencil, Trash2 } from "lucide-react";
import { EmptyState } from "../../components/EmptyState";
import {
  Badge,
  Banner,
  Button,
  ConfirmDialog,
  Input,
  Skeleton,
  Textarea,
  Tooltip,
} from "../../components/ui";
import { formatExplicitTimestamp } from "../../i18n";
import { useUgglaApp } from "../../state/sessionStore";
import { BotPicker } from "./BotPicker";

const MAX_MEMORY_BYTES = 2048;

function describe(err: unknown): string {
  return err instanceof Error ? err.message : String(err);
}

function tooLong(text: string): boolean {
  return new TextEncoder().encode(text).length > MAX_MEMORY_BYTES;
}

/** What each bot remembers: read it, correct it, remove it, and approve what it picked up from
 *  untrusted content before it is allowed to shape later answers. */
export function MemoryView({
  bot: fixedBot,
}: {
  /** Set when the view sits inside one bot's own panel: that bot is used and no picker shows. */
  readonly bot?: BotRecord | undefined;
} = {}): React.ReactElement {
  const { api, timeZone } = useUgglaApp();
  const intl = useIntl();
  const [picked, setPicked] = React.useState<BotRecord | null>(null);
  const bot = fixedBot ?? picked;
  const Heading = fixedBot ? "h3" : "h1";
  const [items, setItems] = React.useState<readonly MemoryItem[] | null>(null);
  const [error, setError] = React.useState<string | null>(null);
  const [reload, setReload] = React.useState(0);
  const [draft, setDraft] = React.useState("");
  const [editing, setEditing] = React.useState<{ id: string; text: string } | null>(null);
  const [removing, setRemoving] = React.useState<MemoryItem | null>(null);

  const botId = bot?.id ?? null;
  React.useEffect(() => {
    if (botId === null) {
      return;
    }
    let stopped = false;
    api
      .listMemories(botId)
      .then((next) => {
        if (!stopped) {
          setItems(next);
          setError(null);
        }
      })
      .catch((err: unknown) => {
        if (!stopped) {
          setError(describe(err));
        }
      });
    return () => {
      stopped = true;
    };
  }, [api, botId, reload]);

  // Open on the bot that most recently learned something, rather than always the first one.
  const chooseRecentBot = React.useCallback(
    async (bots: readonly BotRecord[]): Promise<BotRecord | undefined> => {
      const newest = await Promise.all(
        bots.map(async (candidate) => {
          const memories = await api.listMemories(candidate.id).catch(() => []);
          const latest = memories.reduce(
            (max, memory) => (memory.created_at > max ? memory.created_at : max),
            "",
          );
          return { candidate, latest };
        }),
      );
      const best = newest.reduce<{ candidate: BotRecord; latest: string } | undefined>(
        (top, row) =>
          row.latest !== "" && (top === undefined || row.latest > top.latest) ? row : top,
        undefined,
      );
      return best?.candidate;
    },
    [api],
  );

  const refresh = (): void => {
    setReload((n) => n + 1);
  };
  const act = (work: Promise<unknown>): void => {
    work.then(refresh).catch((err: unknown) => {
      setError(describe(err));
    });
  };

  const tooLongError = (text: string): { error: string } | Record<string, never> =>
    tooLong(text)
      ? {
          error: intl.formatMessage({
            id: "memory.tooLong",
            defaultMessage: "A memory is at most 2048 bytes.",
          }),
        }
      : {};

  const [query, setQuery] = React.useState("");
  const draftRef = React.useRef<HTMLTextAreaElement>(null);
  const needle = query.trim().toLowerCase();
  const shownItems = (items ?? []).filter(
    (m) => needle === "" || m.content.toLowerCase().includes(needle),
  );
  const pending = shownItems.filter((m) => m.status === "pending");
  const active = shownItems.filter((m) => m.status === "active");

  /** Where a memory came from, in words: told by the person, learned in a chat, or taken from
   *  untrusted content. */
  const sourceOf = (memory: MemoryItem): React.ReactNode =>
    memory.tainted_source ? (
      <Badge variant="taint">
        <FormattedMessage id="memory.tainted" defaultMessage="Learned from untrusted content" />
      </Badge>
    ) : memory.source_run !== null ? (
      <FormattedMessage id="memory.fromChat" defaultMessage="Learned in a chat" />
    ) : (
      <FormattedMessage id="memory.fromYou" defaultMessage="You told it" />
    );

  const card = (memory: MemoryItem): React.ReactElement => {
    const isEditing = editing?.id === memory.id;
    const isPending = memory.status === "pending";
    return (
      <li key={memory.id}>
        <article className={`work-card${isPending ? " work-card--pending" : ""}`}>
          {isEditing ? (
            <div className="stack">
              <Textarea
                label={intl.formatMessage({
                  id: "memory.editLabel",
                  defaultMessage: "Edit memory",
                })}
                value={editing.text}
                onChange={(event) => {
                  setEditing({ id: memory.id, text: event.target.value });
                }}
                {...tooLongError(editing.text)}
              />
              <div className="work-card__actions">
                <Button
                  size="sm"
                  disabled={editing.text.trim() === "" || tooLong(editing.text)}
                  onClick={() => {
                    act(api.editMemory(memory.id, editing.text.trim()));
                    setEditing(null);
                  }}
                >
                  <FormattedMessage id="memory.save" defaultMessage="Save" />
                </Button>
                <Button
                  size="sm"
                  variant="ghost"
                  onClick={() => {
                    setEditing(null);
                  }}
                >
                  <FormattedMessage id="memory.cancel" defaultMessage="Cancel" />
                </Button>
              </div>
            </div>
          ) : (
            <>
              <p className="work-card__body">{memory.content}</p>
              {isPending ? (
                <Badge variant="warning">
                  <FormattedMessage
                    id="memory.pending"
                    defaultMessage="Waiting for your approval"
                  />
                </Badge>
              ) : null}
              <div className="work-card__meta">
                <span>{sourceOf(memory)}</span>
                <span aria-hidden="true">·</span>
                <span>{formatExplicitTimestamp(memory.created_at, timeZone)}</span>
              </div>
              <div className="work-card__actions">
                {isPending ? (
                  <Button
                    size="sm"
                    onClick={() => {
                      act(api.approveMemory(memory.id));
                    }}
                  >
                    <FormattedMessage id="memory.approve" defaultMessage="Approve" />
                  </Button>
                ) : null}
                <span className="work-card__hover">
                  <Tooltip
                    content={intl.formatMessage({ id: "memory.edit", defaultMessage: "Edit" })}
                  >
                    <Button
                      size="sm"
                      variant="ghost"
                      aria-label={intl.formatMessage({ id: "memory.edit", defaultMessage: "Edit" })}
                      onClick={() => {
                        setEditing({ id: memory.id, text: memory.content });
                      }}
                    >
                      <Pencil size={14} aria-hidden="true" />
                    </Button>
                  </Tooltip>
                  <Tooltip
                    content={intl.formatMessage({
                      id: "memory.delete",
                      defaultMessage: "Delete",
                    })}
                  >
                    <Button
                      size="sm"
                      variant="ghost"
                      aria-label={intl.formatMessage({
                        id: "memory.delete",
                        defaultMessage: "Delete",
                      })}
                      onClick={() => {
                        setRemoving(memory);
                      }}
                    >
                      <Trash2 size={14} aria-hidden="true" />
                    </Button>
                  </Tooltip>
                </span>
              </div>
            </>
          )}
        </article>
      </li>
    );
  };

  return (
    <section className="work-page" aria-labelledby="memory-title">
      <header className="work-page__head">
        <div className="work-page__intro">
          <Heading id="memory-title">
            <FormattedMessage id="memory.title" defaultMessage="Memory" />
          </Heading>
          <p>
            <FormattedMessage
              id="memory.description"
              defaultMessage="What each bot remembers about you and your work. Correct or remove anything; nothing learned from untrusted content is used until you approve it."
            />
          </p>
        </div>
        {fixedBot ? null : (
          <BotPicker
            selectedId={botId}
            chooseDefault={chooseRecentBot}
            onSelect={(next) => {
              setItems(null);
              setPicked(next);
            }}
          />
        )}
      </header>
      {error !== null ? (
        <Banner variant="danger" role="alert">
          {error}
        </Banner>
      ) : null}
      {bot !== null ? (
        <div className="teach-row">
          <Textarea
            ref={draftRef}
            rows={2}
            label={intl.formatMessage(
              {
                id: "memory.addLabel",
                defaultMessage: "Teach {botName} something to remember",
              },
              { botName: bot.name },
            )}
            value={draft}
            onChange={(event) => {
              setDraft(event.target.value);
            }}
            {...tooLongError(draft)}
          />
          <Button
            disabled={draft.trim() === "" || tooLong(draft)}
            onClick={() => {
              act(api.addMemory(bot.id, draft.trim()));
              setDraft("");
            }}
          >
            <FormattedMessage id="memory.add" defaultMessage="Remember this" />
          </Button>
        </div>
      ) : null}
      {bot !== null && items === null && error === null ? (
        <div className="work-page__section" role="status">
          <span className="sr-only">
            <FormattedMessage id="common.loading" defaultMessage="Loading..." />
          </span>
          <div className="card-grid">
            <Skeleton height="5.5rem" />
            <Skeleton height="5.5rem" />
            <Skeleton height="5.5rem" />
          </div>
        </div>
      ) : null}
      {items !== null && items.length === 0 && bot !== null ? (
        <EmptyState
          bot={bot}
          icon={Brain}
          title={intl.formatMessage({
            id: "memory.emptyTitle",
            defaultMessage: "Nothing remembered yet",
          })}
          action={
            <Button
              variant="secondary"
              onClick={() => {
                draftRef.current?.focus();
              }}
            >
              <FormattedMessage
                id="memory.emptyAction"
                defaultMessage="Teach {botName} something"
                values={{ botName: bot.name }}
              />
            </Button>
          }
        >
          <FormattedMessage
            id="memory.emptyText"
            defaultMessage="Tell {botName} something above, or it will pick things up as you work together."
            values={{ botName: bot.name }}
          />
        </EmptyState>
      ) : null}
      {(items?.length ?? 0) >= 6 ? (
        <Input
          className="work-search"
          type="search"
          hideLabel
          label={intl.formatMessage({
            id: "memory.search",
            defaultMessage: "Search memories",
          })}
          placeholder={intl.formatMessage({
            id: "memory.searchPlaceholder",
            defaultMessage: "Search memories",
          })}
          value={query}
          onChange={(event) => {
            setQuery(event.target.value);
          }}
        />
      ) : null}
      {pending.length > 0 ? (
        <section className="work-page__section" aria-label="Pending">
          <div className="work-section-head">
            <h2>
              <FormattedMessage id="memory.pendingTitle" defaultMessage="Needs your approval" />
            </h2>
            <Badge variant="warning">{pending.length}</Badge>
          </div>
          <ul className="card-grid">{pending.map(card)}</ul>
        </section>
      ) : null}
      {active.length > 0 ? (
        <section className="work-page__section" aria-label="Remembered">
          <div className="work-section-head">
            <h2>
              <FormattedMessage id="memory.activeTitle" defaultMessage="Remembered" />
            </h2>
            <Badge variant="neutral">{active.length}</Badge>
          </div>
          <ul className="card-grid">{active.map(card)}</ul>
        </section>
      ) : null}
      {items !== null && items.length > 0 && shownItems.length === 0 ? (
        <p>
          <FormattedMessage id="memory.noMatch" defaultMessage="Nothing matches that search." />
        </p>
      ) : null}
      <ConfirmDialog
        open={removing !== null}
        onOpenChange={(open) => {
          if (!open) {
            setRemoving(null);
          }
        }}
        title={intl.formatMessage({
          id: "memory.deleteTitle",
          defaultMessage: "Forget this?",
        })}
        description={removing?.content ?? ""}
        confirmLabel={intl.formatMessage({ id: "memory.delete", defaultMessage: "Delete" })}
        onConfirm={() => {
          if (removing !== null) {
            act(api.deleteMemory(removing.id));
          }
          setRemoving(null);
        }}
      />
    </section>
  );
}
