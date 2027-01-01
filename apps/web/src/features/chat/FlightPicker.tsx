import * as React from "react";
import { ChevronDown } from "lucide-react";
import { FormattedMessage, useIntl } from "react-intl";
import type { FlightLevel } from "../../api/types";
import { BrandMark } from "../../components/BrandMark";
import { ConfirmDialog } from "../../components/ui";
import { useUgglaApp } from "../../state/sessionStore";

type Level = FlightLevel["level"];

/** From the most free to the most careful, as the owl sits: the higher, the further it goes. */
const LEVELS: readonly Level[] = ["soar", "glide", "perch"];

/**
 * How far the bot goes before it asks, whatever answers for it. The owl moves to the chosen level.
 * A change counts at once, also in the middle of a reply; a request already on screen still waits.
 */
export function FlightPicker({
  botId,
  botName,
  codingAgent,
}: {
  readonly botId: string;
  readonly botName: string;
  /** A coding agent answers: it has tools of its own on the person's computer. */
  readonly codingAgent: boolean;
}): React.ReactElement | null {
  const intl = useIntl();
  const { api } = useUgglaApp();
  const [level, setLevel] = React.useState<Level | null>(null);
  const [open, setOpen] = React.useState(false);
  const [confirming, setConfirming] = React.useState(false);
  const [saving, setSaving] = React.useState(false);
  const [failed, setFailed] = React.useState(false);
  const root = React.useRef<HTMLDivElement>(null);
  const button = React.useRef<HTMLButtonElement>(null);
  const panelId = React.useId();

  React.useEffect(() => {
    let current = true;
    setLevel(null);
    setOpen(false);
    setFailed(false);
    api
      .getBotFlight(botId)
      .then((kept) => {
        if (current) {
          setLevel(kept.level);
        }
      })
      // Not shown rather than shown wrong.
      .catch(() => undefined);
    return () => {
      current = false;
    };
  }, [api, botId]);

  React.useEffect(() => {
    if (!open || confirming) {
      return undefined;
    }
    const outside = (e: PointerEvent): void => {
      if (e.target instanceof Node && !root.current?.contains(e.target)) {
        setOpen(false);
      }
    };
    const escape = (e: KeyboardEvent): void => {
      if (e.key === "Escape") {
        setOpen(false);
        button.current?.focus();
      }
    };
    document.addEventListener("pointerdown", outside);
    document.addEventListener("keydown", escape);
    return () => {
      document.removeEventListener("keydown", escape);
      document.removeEventListener("pointerdown", outside);
    };
  }, [confirming, open]);

  const names: Record<Level, string> = {
    perch: intl.formatMessage({ id: "flight.perch", defaultMessage: "Perch" }),
    glide: intl.formatMessage({ id: "flight.glide", defaultMessage: "Glide" }),
    soar: intl.formatMessage({ id: "flight.soar", defaultMessage: "Soar" }),
  };
  const about: Record<Level, string> = {
    perch: intl.formatMessage({
      id: "flight.perchAbout",
      defaultMessage: "Asks before every command and file change.",
    }),
    glide: intl.formatMessage(
      {
        id: "flight.glideAbout",
        defaultMessage: "Works freely in {botName}'s computer. Asks before touching yours.",
      },
      { botName },
    ),
    soar: codingAgent
      ? intl.formatMessage({
          id: "flight.soarAbout",
          defaultMessage: "Also runs commands and changes files on your computer without asking.",
        })
      : intl.formatMessage({
          id: "flight.soarAboutFolders",
          defaultMessage: "Also reads and changes files in folders you shared without asking.",
        }),
  };

  const choose = async (next: Level): Promise<void> => {
    setSaving(true);
    setFailed(false);
    try {
      setLevel((await api.setBotFlight(botId, next)).level);
    } catch {
      setFailed(true);
    } finally {
      setSaving(false);
      setConfirming(false);
    }
  };

  if (level === null) {
    return null;
  }
  return (
    <div ref={root} className="flight">
      <button
        ref={button}
        type="button"
        className="composer__chip"
        data-level={level}
        aria-expanded={open}
        aria-controls={panelId}
        aria-label={intl.formatMessage(
          { id: "flight.open", defaultMessage: "How freely {botName} works: {level}. Change it" },
          { botName, level: names[level] },
        )}
        onClick={() => {
          setOpen((was) => !was);
        }}
      >
        <span>{names[level]}</span>
        <ChevronDown size={12} aria-hidden="true" />
      </button>
      {open ? (
        <div id={panelId} className="flight__panel">
          <fieldset className="flight__levels" disabled={saving} data-level={level}>
            <legend>
              <FormattedMessage
                id="flight.title"
                defaultMessage="How freely may {botName} work?"
                values={{ botName }}
              />
            </legend>
            <span className="flight__owl" aria-hidden="true">
              <BrandMark size={22} />
            </span>
            {LEVELS.map((each) => (
              <div key={each} className="flight__level">
                <input
                  type="radio"
                  name={panelId}
                  value={each}
                  aria-labelledby={`${panelId}-${each}`}
                  aria-describedby={`${panelId}-${each}-about`}
                  checked={level === each}
                  onChange={() => {
                    if (each === "soar") {
                      setConfirming(true);
                    } else {
                      void choose(each);
                    }
                  }}
                />
                <span>
                  <strong id={`${panelId}-${each}`}>{names[each]}</strong>
                  <small id={`${panelId}-${each}-about`}>{about[each]}</small>
                </span>
              </div>
            ))}
          </fieldset>
          {failed ? (
            <p role="alert" className="flight__note">
              <FormattedMessage
                id="flight.failed"
                defaultMessage="That could not be saved. Nothing changed."
              />
            </p>
          ) : null}
          <p className="flight__note">
            <FormattedMessage
              id="flight.always"
              defaultMessage="Sending, paying, sign-ins and your connected services still follow their own rules at every level."
            />
          </p>
        </div>
      ) : null}
      <ConfirmDialog
        open={confirming}
        onOpenChange={setConfirming}
        title={intl.formatMessage(
          { id: "flight.confirmTitle", defaultMessage: "Let {botName} soar?" },
          { botName },
        )}
        description={
          codingAgent
            ? intl.formatMessage({
                id: "flight.confirmAbout",
                defaultMessage:
                  "It can then run any command and change or delete any of your files on this computer, without asking. A web page or file it reads could trick it into doing harm.",
              })
            : intl.formatMessage({
                id: "flight.confirmAboutFolders",
                defaultMessage:
                  "It can then change or delete files in the folders you shared, without asking. If you later let a coding agent answer, that agent can also run any command and change any file on this computer. A web page or file it reads could trick it into doing harm.",
              })
        }
        confirmLabel={intl.formatMessage({
          id: "flight.confirm",
          defaultMessage: "Let it soar",
        })}
        isConfirming={saving}
        onConfirm={() => choose("soar")}
      />
    </div>
  );
}
