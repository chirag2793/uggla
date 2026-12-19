import * as React from "react";
import { useIntl } from "react-intl";
import { useOptionalPreferences } from "@/components/glassyui/glass-provider";
import { Switch } from "../../components/ui";
import {
  lensSupported,
  setGlassLens,
  setGlassMenus,
  setGlassStrength,
  setWallpaperDrift,
  useGlassLens,
  useGlassMenus,
  useGlassStrength,
  useWallpaperDrift,
} from "../../state/glassLook";

/**
 * Glass strength and Glass menus, shown in the glass themes. The strength runs from frosted to
 * the clearest glass that keeps text at 4.5:1 (--glass-clearest in tokens.css), so no setting
 * makes text unreadable. With reduced transparency on in the system, every pane stays solid.
 * Glass lens shows only where the browser can draw it (Chromium), and stays off while the system
 * asks for less motion or less transparency.
 */
export function GlassControls(): React.ReactElement {
  const intl = useIntl();
  const strength = useGlassStrength();
  const menus = useGlassMenus();
  const lens = useGlassLens();
  const drift = useWallpaperDrift();
  const { preferences } = useOptionalPreferences();
  const lensHeldOff = preferences.reduceMotion || preferences.reduceTransparency;
  const driftHeldOff = preferences.reduceMotion || preferences.reduceTransparency;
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
      <Switch
        label={intl.formatMessage({
          id: "settings.wallpaperDriftLabel",
          defaultMessage: "Moving wallpaper",
        })}
        description={
          driftHeldOff
            ? intl.formatMessage({
                id: "settings.wallpaperDriftHeldOff",
                defaultMessage: "Off while your system asks for less motion or less transparency.",
              })
            : intl.formatMessage({
                id: "settings.wallpaperDriftDescription",
                defaultMessage:
                  "Let the wallpaper drift slowly behind the glass. Uses graphics power even when you are not touching anything.",
              })
        }
        checked={drift && !driftHeldOff}
        disabled={driftHeldOff}
        onCheckedChange={setWallpaperDrift}
      />
      {lensSupported() ? (
        <Switch
          label={intl.formatMessage({
            id: "settings.glassLensLabel",
            defaultMessage: "Glass lens",
          })}
          description={
            lensHeldOff
              ? intl.formatMessage({
                  id: "settings.glassLensHeldOff",
                  defaultMessage:
                    "Off while your system asks for less motion or less transparency.",
                })
              : intl.formatMessage({
                  id: "settings.glassLensDescription",
                  defaultMessage:
                    "Bend the wallpaper along the edges of the side panel and dialogs, like thick glass. Uses more graphics power.",
                })
          }
          checked={lens && !lensHeldOff}
          disabled={lensHeldOff}
          onCheckedChange={setGlassLens}
        />
      ) : null}
    </>
  );
}
