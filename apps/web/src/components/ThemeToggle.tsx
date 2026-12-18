import * as React from "react";
import { createPortal } from "react-dom";
import { ChevronUp, Moon, Sun } from "lucide-react";
import { useIntl } from "react-intl";
import { useUgglaApp } from "../state/sessionStore";
import { Tooltip } from "./ui";
import {
  flippedTheme,
  GLASS_SYSTEM_THEME,
  SYSTEM_THEME,
  type ThemeChoice,
  type ThemeName,
} from "../tokens/themes";

const MENU_CHOICES: readonly ThemeChoice[] = [
  GLASS_SYSTEM_THEME,
  SYSTEM_THEME,
  "light",
  "dark",
  "high-contrast",
  "glass-light",
  "glass-dark",
];

export interface ThemeToggleProps {
  readonly theme: ThemeName;
  readonly choice: ThemeChoice;
  readonly onChoice: (choice: ThemeChoice) => void;
}

/**
 * One click swaps light and dark inside the current family (including glass).
 * High contrast has no pair, so the click does nothing there and the menu is how you leave it.
 */
export function ThemeToggle({ theme, choice, onChoice }: ThemeToggleProps): React.ReactElement {
  const intl = useIntl();
  const [open, setOpen] = React.useState(false);
  const rootRef = React.useRef<HTMLDivElement>(null);
  const menuRef = React.useRef<HTMLDivElement>(null);
  const menuButtonRef = React.useRef<HTMLButtonElement>(null);
  const menuId = React.useId();
  const next = flippedTheme(theme);
  const darkNow = theme === "dark" || theme === "glass-dark";

  const flipLabel =
    next === null
      ? intl.formatMessage({
          id: "shell.themeHighContrastLocked",
          defaultMessage: "High contrast stays on until you choose another theme",
        })
      : next === "dark" || next === "glass-dark"
        ? intl.formatMessage({ id: "shell.themeToDark", defaultMessage: "Switch to dark" })
        : intl.formatMessage({ id: "shell.themeToLight", defaultMessage: "Switch to light" });
  const menuLabel = intl.formatMessage({
    id: "shell.themeMenu",
    defaultMessage: "Choose a theme",
  });

  const closeMenu = React.useCallback((focusMenuButton: boolean) => {
    setOpen(false);
    if (focusMenuButton) {
      menuButtonRef.current?.focus();
    }
  }, []);

  const [menuStyle, setMenuStyle] = React.useState<React.CSSProperties>({});

  React.useLayoutEffect(() => {
    if (!open) {
      return;
    }
    const position = (): void => {
      const btn = menuButtonRef.current;
      if (!btn) {
        return;
      }
      const rect = btn.getBoundingClientRect();
      const vw = window.innerWidth;
      const vh = window.innerHeight;
      const openAbove = rect.top > 240 || vh - rect.bottom < 220;
      const next: React.CSSProperties = openAbove
        ? { bottom: Math.max(8, vh - rect.top + 4) }
        : { top: Math.min(vh - 16, rect.bottom + 4) };
      if (rect.right >= 200) {
        next.right = Math.max(8, vw - rect.right);
      } else {
        next.left = Math.max(8, rect.left);
      }
      setMenuStyle(next);
    };
    position();
    window.addEventListener("resize", position);
    window.addEventListener("scroll", position, true);
    return () => {
      window.removeEventListener("resize", position);
      window.removeEventListener("scroll", position, true);
    };
  }, [open]);

  React.useEffect(() => {
    if (!open) {
      return;
    }
    const onPointer = (event: PointerEvent): void => {
      const target = event.target as Node;
      if (!rootRef.current?.contains(target) && !menuRef.current?.contains(target)) {
        setOpen(false);
      }
    };
    document.addEventListener("pointerdown", onPointer);
    const checked = menuRef.current?.querySelector<HTMLButtonElement>('[aria-checked="true"]');
    (
      checked ?? menuRef.current?.querySelector<HTMLButtonElement>('[role="menuitemradio"]')
    )?.focus();
    return () => {
      document.removeEventListener("pointerdown", onPointer);
    };
  }, [open]);

  const onMenuKeyDown = (event: React.KeyboardEvent<HTMLDivElement>): void => {
    const items = [
      ...(menuRef.current?.querySelectorAll<HTMLButtonElement>('[role="menuitemradio"]') ?? []),
    ];
    if (items.length === 0) {
      return;
    }
    const index = items.indexOf(document.activeElement as HTMLButtonElement);
    if (event.key === "ArrowDown") {
      event.preventDefault();
      items[(index + 1) % items.length]?.focus();
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      items[(index - 1 + items.length) % items.length]?.focus();
    } else if (event.key === "Home") {
      event.preventDefault();
      items[0]?.focus();
    } else if (event.key === "End") {
      event.preventDefault();
      items[items.length - 1]?.focus();
    } else if (event.key === "Escape") {
      event.preventDefault();
      closeMenu(true);
    }
  };

  const labelOf = (item: ThemeChoice): string => {
    switch (item) {
      case "auto":
        return intl.formatMessage({
          id: "shell.themeGlassSystem",
          defaultMessage: "Glass, follows system",
        });
      case "system":
        return intl.formatMessage({
          id: "shell.themeSystem",
          defaultMessage: "Classic, follows system",
        });
      case "light":
        return intl.formatMessage({ id: "common.themeLight", defaultMessage: "Light theme" });
      case "dark":
        return intl.formatMessage({ id: "common.themeDark", defaultMessage: "Dark theme" });
      case "high-contrast":
        return intl.formatMessage({
          id: "common.themeHighContrast",
          defaultMessage: "High-contrast theme",
        });
      case "glass-light":
        return intl.formatMessage({
          id: "common.themeGlassLight",
          defaultMessage: "Glass light theme",
        });
      case "glass-dark":
        return intl.formatMessage({
          id: "common.themeGlassDark",
          defaultMessage: "Glass dark theme",
        });
    }
  };

  const menuNode = open ? (
    <div
      ref={menuRef}
      id={menuId}
      className="theme-toggle__menu"
      style={menuStyle}
      role="menu"
      tabIndex={-1}
      aria-label={menuLabel}
      onKeyDown={onMenuKeyDown}
    >
      {MENU_CHOICES.map((item) => (
        <button
          key={item}
          type="button"
          role="menuitemradio"
          className="theme-toggle__item"
          aria-checked={choice === item}
          onClick={() => {
            onChoice(item);
            closeMenu(true);
          }}
        >
          {labelOf(item)}
        </button>
      ))}
    </div>
  ) : null;

  return (
    <div ref={rootRef} className="theme-toggle">
      <Tooltip content={flipLabel}>
        <button
          type="button"
          className="icon-button theme-toggle__flip"
          data-testid="theme-toggle"
          aria-label={flipLabel}
          aria-disabled={next === null ? true : undefined}
          onClick={() => {
            if (next !== null) {
              onChoice(next);
            }
          }}
          onContextMenu={(event) => {
            event.preventDefault();
            setOpen(true);
          }}
        >
          {darkNow ? <Sun size={16} aria-hidden="true" /> : <Moon size={16} aria-hidden="true" />}
        </button>
      </Tooltip>
      <Tooltip content={menuLabel}>
        <button
          ref={menuButtonRef}
          type="button"
          className="icon-button theme-toggle__more"
          data-testid="theme-menu"
          aria-label={menuLabel}
          aria-haspopup="menu"
          aria-expanded={open}
          aria-controls={menuId}
          onClick={() => {
            setOpen((prev) => !prev);
          }}
          onContextMenu={(event) => {
            event.preventDefault();
            setOpen(true);
          }}
        >
          <ChevronUp size={14} aria-hidden="true" />
        </button>
      </Tooltip>
      {menuNode && typeof document !== "undefined"
        ? createPortal(menuNode, document.body)
        : menuNode}
    </div>
  );
}

/** The sidebar control, wired to the same theme state as Settings. */
export function ThemeToggleButton(): React.ReactElement {
  const { theme, themeChoice, setThemeChoice } = useUgglaApp();
  return <ThemeToggle theme={theme} choice={themeChoice} onChoice={setThemeChoice} />;
}
