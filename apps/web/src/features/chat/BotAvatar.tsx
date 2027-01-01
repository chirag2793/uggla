import type * as React from "react";
import { GlassAvatar, type AvatarStatus } from "@/components/glass/avatar";
import { Avatar, AVATAR_COLORS } from "../../avatars/Avatar";
import "../../avatars/Avatar.css";
import spriteUrl from "../../avatars/avatars-sprite.svg?url";
import type { AvatarMood } from "../../avatars/avatar-types";
import { lookOf } from "../../avatars/botLook";

/** GlassAvatar's presence dot. Idle reads as available; the older themes hide the dot. */
function presence(mood: AvatarMood): AvatarStatus {
  switch (mood) {
    case "working":
    case "error":
      return "busy";
    case "thinking":
    case "needs-approval":
      return "away";
    default:
      return "online";
  }
}

/** Decorative: the bot's name is always written next to it. The owl is the face; GlassAvatar
 *  shows initials when no face is given. */
export function BotAvatar({
  name,
  config,
  size = 28,
  mood = "idle",
  presence: showPresence = true,
}: {
  readonly name: string;
  readonly config?: Readonly<Record<string, unknown>> | undefined;
  readonly size?: number;
  readonly mood?: AvatarMood;
  /** Off where the owl stands for a look or a name rather than a bot that is there. */
  readonly presence?: boolean;
}): React.ReactElement {
  const look = lookOf(name, config);
  return (
    <GlassAvatar
      {...(name === "" ? {} : { name })}
      size={size >= 96 ? "xl" : size >= 56 ? "lg" : size >= 36 ? "md" : size >= 26 ? "sm" : "xs"}
      {...(showPresence ? { status: presence(mood) } : {})}
      className="bot-avatar"
      aria-hidden="true"
      style={{ ["--ug-avatar-size" as string]: `${String(size)}px` }}
      fallback={
        <Avatar
          shape={look.shape}
          color={look.color}
          size={size}
          mood={mood}
          spriteUrl={spriteUrl}
        />
      }
    />
  );
}

/** The owl on a square tile tinted with its own colour: the picture at the start of a row. */
export function BotTile({
  name,
  config,
  mood = "idle",
}: {
  readonly name: string;
  readonly config?: Readonly<Record<string, unknown>> | undefined;
  readonly mood?: AvatarMood;
}): React.ReactElement {
  const tint = AVATAR_COLORS[lookOf(name, config).color].hex;
  return (
    <span className="side-tile" style={{ ["--tile-tint" as string]: tint }} aria-hidden="true">
      <BotAvatar name={name} config={config} size={30} mood={mood} presence={false} />
    </span>
  );
}
