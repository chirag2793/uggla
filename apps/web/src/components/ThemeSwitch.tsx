import type * as React from "react";
import { Moon } from "lucide-react";
import { FormattedMessage, useIntl } from "react-intl";
import { useUgglaApp } from "../state/sessionStore";
import { flippedTheme } from "../tokens/themes";

/**
 * Dark theme, on or off. High contrast has no pair, so the switch does nothing there and says
 * why; following the system and high contrast are chosen in Settings.
 */
export function ThemeSwitch(): React.ReactElement {
  const intl = useIntl();
  const { theme, setThemeChoice } = useUgglaApp();
  const next = flippedTheme(theme);
  return (
    <button
      type="button"
      role="switch"
      className="account-menu__item"
      data-testid="theme-toggle"
      aria-checked={theme === "glass-dark"}
      aria-disabled={next === null ? true : undefined}
      title={
        next === null
          ? intl.formatMessage({
              id: "shell.themeHighContrastLocked",
              defaultMessage: "High contrast stays on until you turn it off in Settings",
            })
          : undefined
      }
      onClick={() => {
        if (next !== null) {
          setThemeChoice(next);
        }
      }}
    >
      <Moon size={19} aria-hidden="true" />
      <FormattedMessage id="shell.darkTheme" defaultMessage="Dark theme" />
      <span className="account-menu__switch" aria-hidden="true" />
    </button>
  );
}
