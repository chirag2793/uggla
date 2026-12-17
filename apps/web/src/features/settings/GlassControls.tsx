import * as React from "react";
import { useIntl } from "react-intl";
import { Switch } from "../../components/ui";
import {
  setGlassMenus,
  setGlassStrength,
  useGlassMenus,
  useGlassStrength,
} from "../../state/glassLook";

/**
 * Glass strength and Glass menus, shown in the glass themes. The strength runs from frosted to
 * the clearest glass that keeps text at 4.5:1 (--glass-clearest in tokens.css), so no setting
 * makes text unreadable. With reduced transparency on in the system, every pane stays solid.
 */
export function GlassControls(): React.ReactElement {
  const intl = useIntl();
  const strength = useGlassStrength();
  const menus = useGlassMenus();
  const sliderId = React.useId();
  const hintId = React.useId();
  const percent = Math.round(strength * 100);

  return (
    <>
      <div className="glass-strength">
        <label htmlFor={sliderId} className="glass-strength__label">
          {intl.formatMessage({
            id: "settings.glassStrengthLabel",
            defaultMessage: "Glass strength",
          })}
        </label>
        <div className="glass-strength__row">
          <span aria-hidden="true">
            {intl.formatMessage({ id: "settings.glassStrengthFrosted", defaultMessage: "Frosted" })}
          </span>
          <input
            id={sliderId}
            type="range"
            min={0}
            max={100}
            step={5}
            value={percent}
            aria-describedby={hintId}
            aria-valuetext={intl.formatMessage(
              { id: "settings.glassStrengthValue", defaultMessage: "{percent}% clear" },
              { percent },
            )}
            className="glass-strength__slider"
            data-testid="settings-glass-strength"
            onChange={(event) => {
              setGlassStrength(Number(event.target.value) / 100);
            }}
          />
          <span aria-hidden="true">
            {intl.formatMessage({ id: "settings.glassStrengthClear", defaultMessage: "Clear" })}
          </span>
        </div>
        <p id={hintId} className="glass-strength__hint">
          {intl.formatMessage({
            id: "settings.glassStrengthHint",
            defaultMessage:
              "Clearer glass shows more of the wallpaper and blurs it more. Text stays readable at every setting.",
          })}
        </p>
      </div>
      <Switch
        label={intl.formatMessage({
          id: "settings.glassMenusLabel",
          defaultMessage: "Glass menus",
        })}
        description={intl.formatMessage({
          id: "settings.glassMenusDescription",
          defaultMessage:
            "Draw menus, dropdowns and pickers as frosted glass. Off keeps them solid.",
        })}
        checked={menus}
        onCheckedChange={setGlassMenus}
      />
    </>
  );
}
