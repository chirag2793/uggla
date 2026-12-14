import type * as React from "react";
import { useIntl } from "react-intl";
import type { BotRecord } from "../../api/types";
import { BotAvatar } from "./BotAvatar";

/** What has been typed after a leading `@`, when the caret is in it. The server sends a message
 *  that starts with `@Name` to that bot, so only a mention at the start is offered. */
export interface MentionQuery {
  readonly query: string;
  /** Where the `@` is in the draft. */
  readonly start: number;
}

export function mentionQuery(text: string, caret: number): MentionQuery | null {
  const head = text.slice(0, caret);
  const trimmed = head.trimStart();
  if (!trimmed.startsWith("@") || trimmed.includes("\n")) {
    return null;
  }
  return { query: trimmed.slice(1), start: head.length - trimmed.length };
}

/** The bots whose names start with what was typed, other than the one in this conversation. */
export function mentionMatches(
  bots: readonly BotRecord[],
  ownBotId: string | undefined,
  query: string,
): readonly BotRecord[] {
  const typed = query.toLowerCase();
  return bots.filter((b) => b.id !== ownBotId && b.name.trim().toLowerCase().startsWith(typed));
}

/** The bot a message is addressed to and what is said to it, matched as the server matches it:
 *  only at the start, the longest name wins, and the name must end there. */
export function leadingMention(
  bots: readonly BotRecord[],
  ownBotId: string | undefined,
  text: string,
): { readonly bot: BotRecord; readonly rest: string } | null {
  const trimmed = text.trimStart();
  if (!trimmed.startsWith("@")) {
    return null;
  }
  const typed = trimmed.slice(1);
  let best: { bot: BotRecord; length: number } | null = null;
  for (const bot of bots) {
    const name = bot.name.trim();
    if (bot.id === ownBotId || name === "" || (best && name.length <= best.length)) {
      continue;
    }
    const after = typed.slice(name.length);
    if (
      typed.slice(0, name.length).toLowerCase() === name.toLowerCase() &&
      !/^[\p{L}\p{N}_]/u.test(after)
    ) {
      best = { bot, length: name.length };
    }
  }
  return best ? { bot: best.bot, rest: typed.slice(best.length).replace(/^[\s:,]+/, "") } : null;
}

/** A mentioned bot shown as its owl and name. */
export function MentionChip({ bot }: { readonly bot: BotRecord }): React.ReactElement {
  return (
    <span className="mention-chip">
      <BotAvatar name={bot.name} config={bot.config} size={18} presence={false} />
      <span>{bot.name.trim()}</span>
    </span>
  );
}

/** The draft with the typed mention completed to the bot's name, and where the caret goes. */
export function completeMention(
  draft: string,
  mention: MentionQuery,
  caret: number,
  bot: BotRecord,
): { readonly draft: string; readonly caret: number } {
  const before = draft.slice(0, mention.start);
  const after = draft.slice(caret).replace(/^\s+/, "");
  const inserted = `@${bot.name.trim()} `;
  return { draft: `${before}${inserted}${after}`, caret: before.length + inserted.length };
}

export function MentionMenu({
  id,
  bots,
  activeIndex,
  onPick,
}: {
  readonly id: string;
  readonly bots: readonly BotRecord[];
  readonly activeIndex: number;
  readonly onPick: (bot: BotRecord) => void;
}): React.ReactElement {
  const intl = useIntl();
  return (
    <div
      id={id}
      role="listbox"
      className="mention-menu"
      aria-label={intl.formatMessage({
        id: "chat.mentionLabel",
        defaultMessage: "Bots you can mention",
      })}
    >
      {bots.map((bot, index) => (
        <div
          key={bot.id}
          id={`${id}-${String(index)}`}
          role="option"
          tabIndex={-1}
          aria-selected={index === activeIndex}
          className="mention-menu__item"
          // The box keeps focus; a mouse press must not take it away.
          onMouseDown={(event) => {
            event.preventDefault();
            onPick(bot);
          }}
        >
          <BotAvatar name={bot.name} config={bot.config} size={24} />
          <span>{bot.name}</span>
        </div>
      ))}
    </div>
  );
}
