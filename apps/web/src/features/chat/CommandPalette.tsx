import * as React from "react";
import { useNavigate } from "@tanstack/react-router";
import { Plus, Search, SquarePen } from "lucide-react";
import { FormattedMessage, useIntl } from "react-intl";
import {
  GlassDialog,
  GlassDialogContent,
  GlassDialogDescription,
  GlassDialogTitle,
} from "@/components/glassyui/glass-dialog";
import { BotAvatar } from "./BotAvatar";
import { useWorkspace } from "./workspace";

interface Entry {
  readonly key: string;
  readonly label: string;
  readonly hint?: string;
  readonly icon: React.ReactNode;
  readonly run: () => void;
}

/** Ctrl/Cmd+K: jump to a bot or a conversation, start a chat, or create a bot. */
export function CommandPalette(): React.ReactElement {
  const intl = useIntl();
  const navigate = useNavigate();
  const { bots, sessions, selectBot, selectSession, startNewChat, setDialog } = useWorkspace();
  const [open, setOpen] = React.useState(false);
  const [query, setQuery] = React.useState("");
  const [active, setActive] = React.useState(0);

  React.useEffect(() => {
    const onKey = (event: KeyboardEvent): void => {
      if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "k") {
        event.preventDefault();
        setOpen((prev) => !prev);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => {
      window.removeEventListener("keydown", onKey);
    };
  }, []);

  React.useEffect(() => {
    if (open) {
      setQuery("");
      setActive(0);
    }
  }, [open]);

  const go = (action: () => void): void => {
    action();
    setOpen(false);
    void navigate({ to: "/chat" });
  };

  const untitled = intl.formatMessage({ id: "chat.untitled", defaultMessage: "Untitled chat" });
  const entries: Entry[] = [
    {
      key: "new-chat",
      label: intl.formatMessage({ id: "chat.newChat", defaultMessage: "New chat" }),
      icon: <SquarePen size={16} aria-hidden="true" />,
      run: () => {
        go(startNewChat);
      },
    },
    {
      key: "create-bot",
      label: intl.formatMessage({ id: "bots.create", defaultMessage: "Create bot" }),
      icon: <Plus size={16} aria-hidden="true" />,
      run: () => {
        go(() => {
          setDialog("create");
        });
      },
    },
    ...bots.map<Entry>((bot) => ({
      key: `bot-${bot.id}`,
      label: bot.name,
      icon: <BotAvatar name={bot.name} config={bot.config} size={24} />,
      run: () => {
        go(() => {
          selectBot(bot.id);
        });
      },
    })),
    ...sessions.map<Entry>((session) => ({
      key: `session-${session.id}`,
      label: session.title ?? untitled,
      hint: bots.find((b) => b.id === session.bot_id)?.name ?? "",
      icon: <Search size={16} aria-hidden="true" />,
      run: () => {
        go(() => {
          selectSession(session);
        });
      },
    })),
  ];
  const needle = query.trim().toLowerCase();
  const shown = entries
    .filter(
      (e) =>
        needle === "" ||
        e.label.toLowerCase().includes(needle) ||
        (e.hint ?? "").toLowerCase().includes(needle),
    )
    .slice(0, 12);
  const current = Math.min(active, Math.max(shown.length - 1, 0));

  return (
    <GlassDialog open={open} onOpenChange={setOpen}>
      <GlassDialogContent
        className="ui-dialog-content palette"
        closeLabel={intl.formatMessage({ id: "common.close", defaultMessage: "Close" })}
      >
        <GlassDialogTitle className="sr-only">
          <FormattedMessage id="palette.title" defaultMessage="Jump to" />
        </GlassDialogTitle>
        <GlassDialogDescription className="sr-only">
          <FormattedMessage
            id="palette.description"
            defaultMessage="Type to find a bot or conversation, then press Enter."
          />
        </GlassDialogDescription>
        <input
          className="palette__input"
          value={query}
          aria-label={intl.formatMessage({ id: "palette.search", defaultMessage: "Jump to" })}
          placeholder={intl.formatMessage({
            id: "palette.placeholder",
            defaultMessage: "Jump to a bot or conversation…",
          })}
          onChange={(e) => {
            setQuery(e.target.value);
            setActive(0);
          }}
          onKeyDown={(e) => {
            if (e.key === "ArrowDown") {
              e.preventDefault();
              setActive((n) => Math.min(n + 1, shown.length - 1));
            } else if (e.key === "ArrowUp") {
              e.preventDefault();
              setActive((n) => Math.max(n - 1, 0));
            } else if (e.key === "Enter") {
              e.preventDefault();
              shown[current]?.run();
            }
          }}
        />
        <ul className="palette__list">
          {shown.map((entry, index) => (
            <li key={entry.key}>
              <button
                type="button"
                className="palette__item"
                data-active={index === current}
                onMouseEnter={() => {
                  setActive(index);
                }}
                onClick={entry.run}
              >
                {entry.icon}
                <span>{entry.label}</span>
                {entry.hint ? <small>{entry.hint}</small> : null}
              </button>
            </li>
          ))}
        </ul>
      </GlassDialogContent>
    </GlassDialog>
  );
}
