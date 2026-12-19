import * as React from "react";
import { useIntl, type IntlShape } from "react-intl";
import { Banner, Button } from "../../components/ui";
import { WALLPAPER_ACCEPT, type PictureStore } from "../../state/customWallpaper";
import {
  removeCustomWallpaper,
  setWallpaper,
  uploadCustomWallpaper,
  useCustomPicture,
  useWallpaper,
  type UploadProblem,
} from "../../state/glassLook";
import {
  CUSTOM_WALLPAPER,
  DEFAULT_WALLPAPER,
  WALLPAPER_IDS,
  type WallpaperChoice,
} from "../../tokens/wallpapers";

function wallpaperName(intl: IntlShape, id: WallpaperChoice): string {
  switch (id) {
    case "arctic":
      return intl.formatMessage({ id: "settings.wallpaper.arctic", defaultMessage: "Arctic" });
    case "obsidian":
      return intl.formatMessage({ id: "settings.wallpaper.obsidian", defaultMessage: "Obsidian" });
    case "fjord":
      return intl.formatMessage({ id: "settings.wallpaper.fjord", defaultMessage: "Fjord" });
    case "iris":
      return intl.formatMessage({ id: "settings.wallpaper.iris", defaultMessage: "Iris" });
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
    case "custom":
      return intl.formatMessage({
        id: "settings.wallpaper.custom",
        defaultMessage: "Your picture",
      });
  }
}

function problemText(intl: IntlShape, problem: UploadProblem): string {
  switch (problem) {
    case "svg":
      return intl.formatMessage({
        id: "settings.wallpaperProblem.svg",
        defaultMessage:
          "SVG files can't be used as a wallpaper. Choose a PNG, JPEG or WebP picture.",
      });
    case "type":
      return intl.formatMessage({
        id: "settings.wallpaperProblem.type",
        defaultMessage: "That file isn't a PNG, JPEG or WebP picture. Choose one of those.",
      });
    case "size":
      return intl.formatMessage({
        id: "settings.wallpaperProblem.size",
        defaultMessage: "That picture is larger than 8 MB. Choose a smaller one.",
      });
    case "empty":
      return intl.formatMessage({
        id: "settings.wallpaperProblem.empty",
        defaultMessage: "That file is empty. Choose a PNG, JPEG or WebP picture.",
      });
    case "storage":
      return intl.formatMessage({
        id: "settings.wallpaperProblem.storage",
        defaultMessage:
          "This browser couldn't keep the picture. It may be in a private window or out of space.",
      });
  }
}

export interface WallpaperPickerProps {
  /** Where the person's own picture is kept. IndexedDB unless a test passes its own. */
  readonly store?: PictureStore;
}

/** The wallpaper behind the glass themes: the built-in pictures and the person's own. */
export function WallpaperPicker({ store }: WallpaperPickerProps): React.ReactElement {
  const intl = useIntl();
  const current = useWallpaper();
  const picture = useCustomPicture();
  const labelId = React.useId();
  const noteId = React.useId();
  const buttons = React.useRef<(HTMLButtonElement | null)[]>([]);
  const fileInput = React.useRef<HTMLInputElement | null>(null);
  const [problem, setProblem] = React.useState<UploadProblem | null>(null);
  const [busy, setBusy] = React.useState(false);

  const choices: WallpaperChoice[] =
    picture === null ? [...WALLPAPER_IDS] : [...WALLPAPER_IDS, CUSTOM_WALLPAPER];
  const selected = choices.indexOf(current);

  const choose = (index: number): void => {
    const wrapped = (index + choices.length) % choices.length;
    setWallpaper(choices[wrapped] ?? DEFAULT_WALLPAPER);
    buttons.current[wrapped]?.focus();
  };

  const onFile = async (event: React.ChangeEvent<HTMLInputElement>): Promise<void> => {
    const file = event.target.files?.[0];
    // Let the same file be picked again after a problem.
    event.target.value = "";
    if (file === undefined) {
      return;
    }
    setBusy(true);
    try {
      setProblem(await uploadCustomWallpaper(file, store));
    } finally {
      setBusy(false);
    }
  };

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
        {choices.map((id, index) => {
          const checked = id === current;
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
              {id === CUSTOM_WALLPAPER && picture !== null ? (
                <img className="wallpaper-swatch" src={picture} alt="" />
              ) : (
                <span className="wallpaper-swatch" data-swatch={id} aria-hidden="true" />
              )}
              <span className="wallpaper-picker__name">{wallpaperName(intl, id)}</span>
            </button>
          );
        })}
      </div>

      <div className="wallpaper-picker__own">
        <input
          ref={fileInput}
          type="file"
          accept={WALLPAPER_ACCEPT}
          className="sr-only"
          tabIndex={-1}
          aria-hidden="true"
          data-testid="settings-wallpaper-file"
          onChange={(event) => {
            void onFile(event);
          }}
        />
        <Button
          variant="secondary"
          size="sm"
          disabled={busy}
          aria-describedby={noteId}
          data-testid="settings-wallpaper-upload"
          onClick={() => {
            fileInput.current?.click();
          }}
        >
          {picture === null
            ? intl.formatMessage({
                id: "settings.wallpaperUpload",
                defaultMessage: "Use your own picture",
              })
            : intl.formatMessage({
                id: "settings.wallpaperReplace",
                defaultMessage: "Replace your picture",
              })}
        </Button>
        {picture === null ? null : (
          <Button
            variant="ghost"
            size="sm"
            disabled={busy}
            data-testid="settings-wallpaper-remove"
            onClick={() => {
              setProblem(null);
              void removeCustomWallpaper(store);
            }}
          >
            {intl.formatMessage({ id: "settings.wallpaperRemove", defaultMessage: "Remove" })}
          </Button>
        )}
      </div>
      <p id={noteId} className="wallpaper-picker__note">
        {intl.formatMessage({
          id: "settings.wallpaperPrivacy",
          defaultMessage:
            "PNG, JPEG or WebP, up to 8 MB. Your picture stays in this browser and is never sent to Uggla's server.",
        })}
      </p>
      {problem === null ? null : (
        <Banner variant="danger" data-testid="settings-wallpaper-problem">
          {problemText(intl, problem)}
        </Banner>
      )}
    </div>
  );
}
