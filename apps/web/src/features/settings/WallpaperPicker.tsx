import * as React from "react";
import { useIntl, type IntlShape } from "react-intl";
import { setWallpaper, useWallpaper } from "../../state/glassLook";
import { DEFAULT_WALLPAPER, WALLPAPER_IDS, type WallpaperId } from "../../tokens/wallpapers";

function wallpaperName(intl: IntlShape, id: WallpaperId): string {
  switch (id) {
    case "lagoon":
      return intl.formatMessage({ id: "settings.wallpaper.lagoon", defaultMessage: "Lagoon" });
    case "daybreak":
      return intl.formatMessage({ id: "settings.wallpaper.daybreak", defaultMessage: "Daybreak" });
    case "meadow":
      return intl.formatMessage({ id: "settings.wallpaper.meadow", defaultMessage: "Meadow" });
    case "orchid":
      return intl.formatMessage({ id: "settings.wallpaper.orchid", defaultMessage: "Orchid" });
    case "borealis":
      return intl.formatMessage({ id: "settings.wallpaper.borealis", defaultMessage: "Borealis" });
    case "soft":
      return intl.formatMessage({
        id: "settings.wallpaper.soft",
        defaultMessage: "Soft gradient",
      });
  }
}

/** The wallpaper behind the glass themes: one swatch per built-in picture. */
export function WallpaperPicker(): React.ReactElement {
  const intl = useIntl();
  const current = useWallpaper();
  const labelId = React.useId();
  const buttons = React.useRef<(HTMLButtonElement | null)[]>([]);

  const choose = (index: number): void => {
    const wrapped = (index + WALLPAPER_IDS.length) % WALLPAPER_IDS.length;
    setWallpaper(WALLPAPER_IDS[wrapped] ?? DEFAULT_WALLPAPER);
    buttons.current[wrapped]?.focus();
  };
  const selected = WALLPAPER_IDS.indexOf(current as WallpaperId);

  return (
    <div className="wallpaper-picker">
      <span id={labelId} className="wallpaper-picker__label">
        {intl.formatMessage({ id: "settings.wallpaperLabel", defaultMessage: "Wallpaper" })}
      </span>
      <div
        role="radiogroup"
        aria-labelledby={labelId}
        className="wallpaper-picker__swatches"
        data-testid="settings-wallpaper"
      >
        {WALLPAPER_IDS.map((id, index) => {
          const checked = id === current;
          const name = wallpaperName(intl, id);
          return (
            <button
              key={id}
              ref={(node) => {
                buttons.current[index] = node;
              }}
              type="button"
              role="radio"
              aria-checked={checked}
              // One tab stop for the group; the arrow keys move between pictures.
              tabIndex={checked || (selected < 0 && index === 0) ? 0 : -1}
              className="wallpaper-picker__option"
              data-testid={`settings-wallpaper-${id}`}
              onClick={() => {
                setWallpaper(id);
              }}
              onKeyDown={(event) => {
                if (event.key === "ArrowRight" || event.key === "ArrowDown") {
                  event.preventDefault();
                  choose(index + 1);
                } else if (event.key === "ArrowLeft" || event.key === "ArrowUp") {
                  event.preventDefault();
                  choose(index - 1);
                }
              }}
            >
              <span className="wallpaper-swatch" data-swatch={id} aria-hidden="true" />
              <span className="wallpaper-picker__name">{name}</span>
            </button>
          );
        })}
      </div>
    </div>
  );
}
