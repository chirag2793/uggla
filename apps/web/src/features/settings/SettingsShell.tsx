import * as React from "react";
import { useRouter } from "@tanstack/react-router";
import { Cpu, Laptop, Lock, ShieldCheck, SlidersHorizontal, type LucideIcon } from "lucide-react";
import { FormattedMessage, useIntl } from "react-intl";
import { useSlidingIndicator } from "../../components/glass/indicator";
import { PageHeader } from "../../components/PageHeader";
import { AppLink, Badge } from "../../components/ui";
import { SETTINGS_PAGES } from "../../routes/navigation";
import { useAdvancedMode } from "../../state/interfaceMode";
import { useUgglaApp } from "../../state/sessionStore";

export type SettingsSection = "general" | "computers" | "models" | "surfaces";

export const SETTINGS_SECTIONS: readonly {
  readonly id: SettingsSection;
  readonly icon: LucideIcon;
}[] = [
  { id: "general", icon: SlidersHorizontal },
  { id: "models", icon: Cpu },
  { id: "computers", icon: Laptop },
  { id: "surfaces", icon: ShieldCheck },
];

export interface SettingsRouterLike {
  subscribe?: (eventType: "onResolved", fn: () => void) => () => void;
  navigate?: (opts: {
    to: string;
    search?: Record<string, string>;
    replace?: boolean;
  }) => Promise<void> | void;
}

/** Settings: its sections and the pages that belong to it on the left, the open one beside them.
 *  On a phone the list is one row that scrolls sideways. */
export function SettingsShell({
  current,
  onSelectSection,
  children,
}: {
  /** The open section, or the path of the open page. */
  readonly current: string;
  /** Set by the Settings page, which shows its sections itself. Other pages go there. */
  readonly onSelectSection?: (section: SettingsSection) => void;
  readonly children: React.ReactNode;
}): React.ReactElement {
  const intl = useIntl();
  const router = useRouter({ warn: false }) as unknown as SettingsRouterLike | undefined;
  const { hasRole } = useUgglaApp();
  const advancedMode = useAdvancedMode();
  const navRef = React.useRef<HTMLElement | null>(null);
  const indicatorRef = React.useRef<HTMLSpanElement | null>(null);
  useSlidingIndicator(navRef, indicatorRef, {
    selected: '.settings__nav-item[aria-current="page"]',
  });

  // The open one can be out of sight at the far end of the row on a phone.
  React.useEffect(() => {
    const nav = navRef.current;
    const open = nav?.querySelector<HTMLElement>('[aria-current="page"]');
    if (nav && open && nav.scrollWidth > nav.clientWidth) {
      nav.scrollLeft = open.offsetLeft - (nav.clientWidth - open.offsetWidth) / 2;
    }
  }, [current]);

  const sectionLabel = (id: SettingsSection): string =>
    id === "general"
      ? intl.formatMessage({ id: "settings.sectionGeneral", defaultMessage: "General" })
      : id === "computers"
        ? intl.formatMessage({ id: "settings.sectionComputers", defaultMessage: "Computers" })
        : id === "models"
          ? intl.formatMessage({ id: "settings.sectionModels", defaultMessage: "Models" })
          : intl.formatMessage({
              id: "settings.sectionSurfaces",
              defaultMessage: "Surfaces & policy",
            });

  return (
    <div className="settings-page">
      <PageHeader title={<FormattedMessage id="nav.settings" />} />
      <div className="settings">
        <nav
          ref={navRef}
          className="settings__nav"
          aria-label={intl.formatMessage({
            id: "settings.sectionsLabel",
            defaultMessage: "Settings sections",
          })}
        >
          <span ref={indicatorRef} className="settings__nav-indicator" aria-hidden="true" />
          {SETTINGS_SECTIONS.map(({ id, icon: Icon }) => (
            <button
              key={id}
              type="button"
              className="settings__nav-item"
              aria-current={current === id ? "page" : undefined}
              onClick={() => {
                if (onSelectSection) {
                  onSelectSection(id);
                } else {
                  void router?.navigate?.({
                    to: "/settings",
                    search: id === "general" ? {} : { section: id },
                  });
                }
              }}
            >
              <Icon size={18} aria-hidden="true" />
              {sectionLabel(id)}
            </button>
          ))}
          {router
            ? SETTINGS_PAGES.filter(
                (page) => advancedMode || page.advanced !== true || page.to === current,
              ).map(({ to, testId, messageId, icon: Icon, requiredRoles }) => (
                <AppLink
                  key={to}
                  to={to}
                  className="settings__nav-item"
                  data-testid={testId}
                  aria-current={current === to ? "page" : undefined}
                >
                  <Icon size={18} aria-hidden="true" />
                  <FormattedMessage id={messageId} />
                  {requiredRoles && !hasRole(requiredRoles) ? (
                    <Badge
                      variant="neutral"
                      aria-label={intl.formatMessage({
                        id: "shell.roleRestrictedBadge",
                        defaultMessage: "Role restricted",
                      })}
                    >
                      <Lock size={12} aria-hidden="true" />
                    </Badge>
                  ) : null}
                </AppLink>
              ))
            : null}
        </nav>
        <div key={current} className="settings__body stack">
          {children}
        </div>
      </div>
    </div>
  );
}
