import * as React from "react";
import { Button, ConfirmDialog, Tooltip } from "../../components/ui";
import { ChevronDown, ChevronRight, Plus, Settings, SquarePen, Trash2, Users } from "lucide-react";
import { FormattedMessage, useIntl } from "react-intl";
import type { SessionRecord } from "../../api/types";
import { useBusyBotIds } from "../../state/busyBots";
import { BotAvatar } from "./BotAvatar";
import { NewGroupDialog } from "./NewGroupDialog";
import { useWorkspace } from "./workspace";

/** Sidebar: one row per bot. The selected bot lists its other conversations underneath. */
export function ConversationList({ onOpen }: { readonly onOpen?: () => void }): React.ReactElement {
  const intl = useIntl();
  const {
    bots,
    sessions,
    selectedBot,
    selectedSession,
    loading,
    selectBot,
    selectSession,
    startNewChat,
    setDialog,
    groups,
    removeGroup,
    removeSession,
  } = useWorkspace();
  const [groupOpen, setGroupOpen] = React.useState(false);
  // The conversation waiting for a yes to being deleted.
  const [deleting, setDeleting] = React.useState<SessionRecord | null>(null);
  const [deletingBusy, setDeletingBusy] = React.useState(false);
  const busyBotIds = useBusyBotIds();
  const [query, setQuery] = React.useState("");
  // Bots whose chat list is folded away; clicking the open bot again folds or unfolds it.
  const [folded, setFolded] = React.useState<ReadonlySet<string>>(new Set());
  const untitled = intl.formatMessage({ id: "chat.untitled", defaultMessage: "Untitled chat" });
  const needle = query.trim().toLowerCase();
  const matches = (text: string): boolean => text.toLowerCase().includes(needle);

  const rows = bots
    .map((bot) => {
      const own = sessions.filter((s) => s.bot_id === bot.id);
      const found = needle ? own.filter((s) => matches(s.title ?? untitled)) : [];
      return { bot, own, found };
    })
    .filter((row) => !needle || matches(row.bot.name) || row.found.length > 0);

  return (
    <div className="side-chats">
      <div className="side-actions">
        <Button
          type="button"
          variant="primary"
          className="side-action"
          onClick={() => {
            startNewChat();
            onOpen?.();
          }}
        >
          <SquarePen size={16} aria-hidden="true" />
          <FormattedMessage id="chat.newChat" defaultMessage="New chat" />
        </Button>
      </div>

      <input
        type="search"
        className="side-search"
        value={query}
        aria-label={intl.formatMessage({
          id: "chat.search",
          defaultMessage: "Search conversations",
        })}
        placeholder={intl.formatMessage({
          id: "chat.searchPlaceholder",
          defaultMessage: "Search…",
        })}
        onChange={(e) => {
          setQuery(e.target.value);
        }}
      />

      <div className="side-section">
        <span aria-hidden="true">
          <FormattedMessage id="chat.messages" defaultMessage="Messages" />
        </span>
        <Tooltip content={intl.formatMessage({ id: "bots.create", defaultMessage: "Create bot" })}>
          <button
            type="button"
            className="icon-button"
            aria-label={intl.formatMessage({ id: "bots.create", defaultMessage: "Create bot" })}
            onClick={() => {
              setDialog("create");
            }}
          >
            <Plus size={18} aria-hidden="true" />
          </button>
        </Tooltip>
      </div>

      {!loading && bots.length === 0 ? (
        <p className="side-empty">
          <FormattedMessage
            id="bots.empty"
            defaultMessage="No bots configured yet. Create a bot to start chatting."
          />
        </p>
      ) : null}

      <ul
        className="side-list"
        aria-label={intl.formatMessage({
          id: "chat.conversations",
          defaultMessage: "Conversations",
        })}
      >
        {rows.map(({ bot, own, found }) => {
          const selected = bot.id === selectedBot?.id;
          const foldable = !needle && selected && own.length > 1;
          const isFolded = foldable && folded.has(bot.id);
          const nested = needle ? found : foldable && !isFolded ? own : [];
          const latest = own[0];
          return (
            <li key={bot.id}>
              <div className="side-bot">
                <button
                  type="button"
                  className="side-chat"
                  aria-current={selected ? "true" : undefined}
                  aria-expanded={foldable ? !isFolded : undefined}
                  onClick={() => {
                    if (foldable) {
                      setFolded((prev) => {
                        const next = new Set(prev);
                        if (!next.delete(bot.id)) {
                          next.add(bot.id);
                        }
                        return next;
                      });
                      return;
                    }
                    selectBot(bot.id);
                    onOpen?.();
                  }}
                >
                  <BotAvatar
                    name={bot.name}
                    config={bot.config}
                    size={36}
                    mood={busyBotIds.has(bot.id) ? "working" : "idle"}
                  />
                  <span className="side-chat__text">
                    <span className="side-chat__bot">
                      {bot.name}
                      {busyBotIds.has(bot.id) ? (
                        <span
                          className="busy-dot"
                          role="img"
                          aria-label={intl.formatMessage({
                            id: "chat.botWorking",
                            defaultMessage: "Working",
                          })}
                        />
                      ) : null}
                    </span>
                    <span className="side-chat__title">
                      {foldable ? (
                        <FormattedMessage
                          id="chat.conversationCount"
                          defaultMessage="{count, plural, one {# conversation} other {# conversations}}"
                          values={{ count: own.length }}
                        />
                      ) : latest ? (
                        (latest.title ?? untitled)
                      ) : (
                        <FormattedMessage id="chat.noMessages" defaultMessage="No messages yet" />
                      )}
                    </span>
                  </span>
                  {foldable ? (
                    isFolded ? (
                      <ChevronRight size={14} aria-hidden="true" className="side-chat__fold" />
                    ) : (
                      <ChevronDown size={14} aria-hidden="true" className="side-chat__fold" />
                    )
                  ) : null}
                </button>
                <Tooltip
                  content={intl.formatMessage(
                    { id: "bots.settingsNamed", defaultMessage: "Settings for {botName}" },
                    { botName: bot.name },
                  )}
                >
                  <button
                    type="button"
                    className="icon-button side-bot__delete side-bot__settings"
                    aria-label={intl.formatMessage(
                      { id: "bots.settingsNamed", defaultMessage: "Settings for {botName}" },
                      { botName: bot.name },
                    )}
                    onClick={() => {
                      selectBot(bot.id);
                      setDialog("configure");
                    }}
                  >
                    <Settings size={16} aria-hidden="true" />
                  </button>
                </Tooltip>
                <Tooltip
                  content={intl.formatMessage(
                    { id: "bots.deleteNamed", defaultMessage: "Delete {botName}" },
                    { botName: bot.name },
                  )}
                >
                  <button
                    type="button"
                    className="icon-button side-bot__delete"
                    aria-label={intl.formatMessage(
                      { id: "bots.deleteNamed", defaultMessage: "Delete {botName}" },
                      { botName: bot.name },
                    )}
                    onClick={() => {
                      selectBot(bot.id);
                      setDialog("delete");
                    }}
                  >
                    <Trash2 size={16} aria-hidden="true" />
                  </button>
                </Tooltip>
              </div>
              {nested.length > 0 ? (
                <ul className="side-sessions">
                  {nested.map((session) => {
                    const sessionName = session.title ?? untitled;
                    const deleteLabel = intl.formatMessage(
                      { id: "chat.deleteNamed", defaultMessage: "Delete chat {name}" },
                      { name: sessionName },
                    );
                    return (
                      <li key={session.id} className="side-bot">
                        <button
                          type="button"
                          className="side-chat"
                          aria-current={session.id === selectedSession?.id ? "true" : undefined}
                          onClick={() => {
                            selectSession(session);
                            onOpen?.();
                          }}
                        >
                          <span className="side-chat__title">{sessionName}</span>
                        </button>
                        <Tooltip content={deleteLabel}>
                          <button
                            type="button"
                            className="icon-button side-bot__delete"
                            aria-label={deleteLabel}
                            onClick={() => {
                              setDeleting(session);
                            }}
                          >
                            <Trash2 size={14} aria-hidden="true" />
                          </button>
                        </Tooltip>
                      </li>
                    );
                  })}
                </ul>
              ) : null}
            </li>
          );
        })}
      </ul>

      <div className="side-section">
        <span aria-hidden="true">
          <FormattedMessage id="groups.title" defaultMessage="Groups" />
        </span>
        <Tooltip content={intl.formatMessage({ id: "groups.new", defaultMessage: "New group" })}>
          <button
            type="button"
            className="icon-button"
            aria-label={intl.formatMessage({ id: "groups.new", defaultMessage: "New group" })}
            disabled={bots.length < 2}
            onClick={() => {
              setGroupOpen(true);
            }}
          >
            <Plus size={18} aria-hidden="true" />
          </button>
        </Tooltip>
      </div>
      {groups.length > 0 ? (
        <ul
          className="side-list side-groups"
          aria-label={intl.formatMessage({ id: "groups.list", defaultMessage: "Groups" })}
        >
          {groups.map((group) => {
            const chat = sessions.find((s) => s.id === group.session_id);
            return (
              <li key={group.id} className="side-bot">
                <button
                  type="button"
                  className="side-chat"
                  aria-current={selectedSession?.id === group.session_id ? "true" : undefined}
                  onClick={() => {
                    if (chat) {
                      selectSession(chat);
                    } else {
                      selectBot(group.lead);
                    }
                    onOpen?.();
                  }}
                >
                  <span className="side-group__icon" aria-hidden="true">
                    <Users size={18} />
                  </span>
                  <span className="side-chat__text">
                    <span className="side-chat__bot">{group.name}</span>
                    <span className="side-chat__title">
                      <FormattedMessage
                        id="groups.memberCount"
                        defaultMessage="{count, plural, one {# bot} other {# bots}}"
                        values={{ count: group.members.length }}
                      />
                    </span>
                  </span>
                </button>
                <Tooltip
                  content={intl.formatMessage(
                    { id: "groups.deleteNamed", defaultMessage: "Delete group {name}" },
                    { name: group.name },
                  )}
                >
                  <button
                    type="button"
                    className="icon-button side-bot__delete"
                    aria-label={intl.formatMessage(
                      { id: "groups.deleteNamed", defaultMessage: "Delete group {name}" },
                      { name: group.name },
                    )}
                    onClick={() => {
                      void removeGroup(group);
                    }}
                  >
                    <Trash2 size={16} aria-hidden="true" />
                  </button>
                </Tooltip>
              </li>
            );
          })}
        </ul>
      ) : null}
      <ConfirmDialog
        open={deleting !== null}
        onOpenChange={(open) => {
          if (!open) {
            setDeleting(null);
          }
        }}
        title={intl.formatMessage({ id: "chat.deleteTitle", defaultMessage: "Delete chat" })}
        description={intl.formatMessage(
          {
            id: "chat.deleteDescription",
            defaultMessage:
              "Delete {name}? It leaves your list and cannot be opened again. Receipts and the audit log are kept.",
          },
          { name: deleting?.title ?? untitled },
        )}
        confirmLabel={intl.formatMessage({
          id: "chat.deleteConfirm",
          defaultMessage: "Delete chat",
        })}
        isConfirming={deletingBusy}
        onConfirm={() => {
          if (deleting === null) {
            return;
          }
          setDeletingBusy(true);
          void removeSession(deleting).then(() => {
            setDeletingBusy(false);
            setDeleting(null);
          });
        }}
      />
      <NewGroupDialog
        open={groupOpen}
        onOpenChange={setGroupOpen}
        onCreated={() => {
          onOpen?.();
        }}
      />
    </div>
  );
}
