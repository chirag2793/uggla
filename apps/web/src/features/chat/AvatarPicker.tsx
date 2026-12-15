import type * as React from "react";
import { Check } from "lucide-react";
import { FormattedMessage } from "react-intl";
import { AVATAR_COLORS, AVATAR_COLOR_IDS, AVATAR_SHAPE_META } from "../../avatars/avatar-types";
import type { BotLook } from "../../avatars/botLook";
import { BotAvatar } from "./BotAvatar";

/** Shape and colour choice as two native radio groups. */
export function AvatarPicker({
  look,
  onChange,
}: {
  readonly look: BotLook;
  readonly onChange: (look: BotLook) => void;
}): React.ReactElement {
  return (
    <>
      <fieldset className="avatar-picker">
        <legend>
          <FormattedMessage id="bots.avatarShape" defaultMessage="Shape" />
        </legend>
        <div className="avatar-picker__grid">
          {AVATAR_SHAPE_META.map((shape) => (
            <label key={shape.id} className="avatar-picker__shape">
              <input
                type="radio"
                name="avatar-shape"
                className="sr-only"
                checked={look.shape === shape.id}
                onChange={() => {
                  onChange({ ...look, shape: shape.id });
                }}
              />
              <BotAvatar
                name=""
                config={{ avatar: { ...look, shape: shape.id } }}
                size={40}
                presence={false}
              />
              <span>{shape.name}</span>
            </label>
          ))}
        </div>
      </fieldset>

      <fieldset className="avatar-picker">
        <legend>
          <FormattedMessage id="bots.avatarColor" defaultMessage="Color" />
        </legend>
        <div className="avatar-picker__grid">
          {AVATAR_COLOR_IDS.map((id) => {
            const color = AVATAR_COLORS[id];
            return (
              <label
                key={id}
                className="avatar-picker__swatch"
                title={color.name}
                style={{
                  backgroundColor: color.hex,
                  color: color.outline ? "var(--text-primary)" : "var(--text-inverse)",
                }}
              >
                <input
                  type="radio"
                  name="avatar-color"
                  className="sr-only"
                  aria-label={color.name}
                  checked={look.color === id}
                  onChange={() => {
                    onChange({ ...look, color: id });
                  }}
                />
                {look.color === id ? <Check size={16} aria-hidden="true" /> : null}
              </label>
            );
          })}
        </div>
      </fieldset>
    </>
  );
}
