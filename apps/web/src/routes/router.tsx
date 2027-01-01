import * as React from "react";
import DOMPurify from "dompurify";
import {
  Link,
  Outlet,
  createBrowserHistory,
  createMemoryHistory,
  createRootRoute,
  createRoute,
  createRouter,
  useLocation,
  useNavigate,
  type RouterHistory,
} from "@tanstack/react-router";
import { Bell, Lock, LogOut, Menu, PanelLeftClose, PanelLeftOpen, Settings, X } from "lucide-react";
import { FormattedMessage, useIntl } from "react-intl";
import { Banner, Button, Card, SkipLink, TooltipProvider, Tooltip } from "../components/ui";
import { SectionTabs } from "../components/SectionTabs";
import { ThemeSwitch } from "../components/ThemeSwitch";
import { CrashScreen } from "../components/ErrorBoundary";
import { usePendingApprovals } from "../features/approvals/usePendingApprovals";
import { AuthView } from "../features/auth/AuthView";
import { CommandPalette } from "../features/chat/CommandPalette";
import { ConversationList } from "../features/chat/ConversationList";
import { useWorkspace, WorkspaceProvider } from "../features/chat/workspace";
import { UpdateBanner } from "../features/settings/UpdateBanner";
import { SettingsShell } from "../features/settings/SettingsShell";
import { SettingsView } from "../features/settings/SettingsView";
import { formatExplicitTimestamp } from "../i18n";
import { useUgglaApp } from "../state/sessionStore";
import {
  CHAT_PATHS,
  RAIL_ITEMS,
  SETTINGS_PATHS,
  sectionOf,
  type AppRoutePath,
  type RailItem,
} from "./navigation";

export type { AppRoutePath } from "./navigation";

const LazyBotsAndChatView = React.lazy(() =>
  import("../features/chat/BotsAndChatView").then((m) => ({
    default: m.BotsAndChatView,
  })),
);

const LazyLiveViewPanel = React.lazy(() =>
  import("../features/liveview/LiveViewPanel").then((m) => ({
    default: m.LiveViewPanel,
  })),
);

const LazyApprovalsView = React.lazy(() =>
  import("../features/approvals/ApprovalsView").then((m) => ({
    default: m.ApprovalsView,
  })),
);

const LazyRoutinesView = React.lazy(() =>
  import("../features/routines/RoutinesView").then((m) => ({
    default: m.RoutinesView,
  })),
);

const LazyWorkView = React.lazy(() =>
  import("../features/work/WorkView").then((m) => ({
    default: m.WorkView,
  })),
);

const LazyPagesView = React.lazy(() =>
  import("../features/pages/PagesView").then((m) => ({
    default: m.PagesView,
  })),
);

const LazyArtifactsView = React.lazy(() =>
  import("../features/artifacts/ArtifactsView").then((m) => ({
    default: m.ArtifactsView,
  })),
);

const LazyMemoryView = React.lazy(() =>
  import("../features/memory/MemoryView").then((m) => ({
    default: m.MemoryView,
  })),
);

const LazySkillsView = React.lazy(() =>
  import("../features/skills/SkillsView").then((m) => ({
    default: m.SkillsView,
  })),
);

const LazyUsageView = React.lazy(() =>
  import("../features/usage/UsageView").then((m) => ({
    default: m.UsageView,
  })),
);

const LazyVaultView = React.lazy(() =>
  import("../features/vault/VaultView").then((m) => ({
    default: m.VaultView,
  })),
);

const LazyConnectorsView = React.lazy(() =>
  import("../features/connectors/ConnectorsView").then((m) => ({
    default: m.ConnectorsView,
  })),
);

/** The first letters of up to two words of a name, for the account button. */
function initialsOf(name: string): string {
  const words = name.trim().split(/\s+/).filter(Boolean);
  const letters = [words[0], words.length > 1 ? words[words.length - 1] : undefined].map(
    (word) => Array.from(word ?? "")[0] ?? "",
  );
  return letters.join("").toUpperCase();
}

function RouteLoadingFallback(): React.ReactElement {
  return (
    <div role="status" className="ui-card">
      <FormattedMessage id="common.loading" />
    </div>
  );
}

function HomeRouteView(): React.ReactElement {
  const { session, loginEnabled } = useUgglaApp();
  if (!loginEnabled || session?.authenticated) {
    return <LazyBotsAndChatView />;
  }
  return <AuthView />;
}

function AuthRouteView(): React.ReactElement {
  const { loginEnabled } = useUgglaApp();
  return loginEnabled ? <AuthView /> : <LazyBotsAndChatView />;
}

function ProtectedRoute({ children }: { readonly children: React.ReactNode }): React.ReactElement {
  const { session, loginEnabled } = useUgglaApp();
  if (loginEnabled && !session?.authenticated) {
    return <AuthView />;
  }
  return <>{children}</>;
}

export interface AppShellProps {
  readonly children?: React.ReactNode;
}

export function AppShell({ children }: AppShellProps = {}): React.ReactElement {
  const intl = useIntl();
  const location = useLocation();
  const {
    loginEnabled,
    session,
    sessionExpired,
    signOut,
    ws,
    wsState,
    density,
    timeZone,
    notifications,
    dismissNotification,
    hasRole,
  } = useUgglaApp();

  const [mobileMenuOpen, setMobileMenuOpen] = React.useState(false);
  // The side panel can be folded away on a wide screen; the choice is remembered.
  const [navCollapsed, setNavCollapsed] = React.useState(() => {
    try {
      return globalThis.localStorage.getItem("uggla.nav-collapsed") === "1";
    } catch {
      return false;
    }
  });
  const accountRef = React.useRef<HTMLDetailsElement | null>(null);
  const closeAccountMenu = (): void => {
    accountRef.current?.removeAttribute("open");
  };
  const toggleNavCollapsed = (): void => {
    setNavCollapsed((prev) => {
      const next = !prev;
      closeAccountMenu();
      try {
        globalThis.localStorage.setItem("uggla.nav-collapsed", next ? "1" : "0");
      } catch {
        // Not remembered; it still works for this visit.
      }
      return next;
    });
  };
  const [notificationsOpen, setNotificationsOpen] = React.useState(false);
  const [isSigningOut, setIsSigningOut] = React.useState(false);

  React.useEffect(() => {
    if (typeof document !== "undefined") {
      document.documentElement.setAttribute("data-density", density);
    }
  }, [density]);

  React.useEffect(() => {
    if (session?.authenticated) {
      ws.connect();
    }
  }, [session?.authenticated, ws]);

  const currentPath = location.pathname;
  const isAuthRoute = currentPath === "/auth";
  const navigate = useNavigate();
  const pendingCount = usePendingApprovals(10_000, currentPath).pending.length;

  const closeMenu = (): void => {
    setMobileMenuOpen(false);
    closeAccountMenu();
  };

  const section = sectionOf(currentPath);

  const renderRailItem = (item: RailItem): React.ReactElement => {
    const Icon = item.icon;
    const isRoleRestricted = Boolean(item.requiredRoles) && !hasRole(item.requiredRoles ?? []);
    // What waits for the person: requests to answer, or messages from the app itself.
    const count =
      item.to === "/approvals" ? pendingCount : item.to === "/work" ? notifications.length : 0;
    const countId = `${item.testId}-count`;
    return (
      <li key={item.to}>
        <Link
          to={item.to}
          data-testid={item.testId}
          aria-current={item.pages.includes(currentPath) ? "page" : undefined}
          aria-describedby={count > 0 ? countId : undefined}
          className="app-rail__item"
          onClick={closeMenu}
        >
          <Icon size={21} strokeWidth={1.75} aria-hidden="true" />
          <span className="app-rail__label">
            <FormattedMessage id={item.messageId} />
          </span>
          {count > 0 ? (
            <span className="app-rail__count" aria-hidden="true">
              {count > 99 ? "99+" : count}
            </span>
          ) : null}
          {isRoleRestricted ? (
            <span
              className="app-rail__lock"
              role="img"
              aria-label={intl.formatMessage({
                id: "shell.roleRestrictedBadge",
                defaultMessage: "Role restricted",
              })}
            >
              <Lock size={11} aria-hidden="true" />
            </span>
          ) : null}
        </Link>
        {count > 0 ? (
          <span id={countId} className="sr-only">
            <FormattedMessage
              id="nav.pendingApprovals"
              defaultMessage="{count} pending"
              values={{ count }}
            />
          </span>
        ) : null}
      </li>
    );
  };

  const handleSignOut = async (): Promise<void> => {
    setIsSigningOut(true);
    try {
      await signOut();
    } finally {
      setIsSigningOut(false);
    }
  };

  const wsLabel =
    wsState === "connected"
      ? intl.formatMessage({
          id: "shell.wsConnected",
          defaultMessage: "Connected",
        })
      : wsState === "connecting"
        ? intl.formatMessage({
            id: "shell.wsConnecting",
            defaultMessage: "Connecting",
          })
        : wsState === "reconnecting"
          ? intl.formatMessage({
              id: "shell.wsReconnecting",
              defaultMessage: "Reconnecting",
            })
          : intl.formatMessage({
              id: "shell.wsDisconnected",
              defaultMessage: "Disconnected",
            });

  const signedIn = Boolean(session?.authenticated);
  const accountName = session?.display_name ?? session?.org_id ?? "Uggla";
  React.useEffect(() => {
    closeAccountMenu();
  }, [currentPath]);
  React.useEffect(() => {
    const closeOutside = (event: PointerEvent): void => {
      const target = event.target as Element;
      if (accountRef.current?.open && !accountRef.current.contains(target)) {
        closeAccountMenu();
      }
    };
    const closeOnEscape = (event: KeyboardEvent): void => {
      const account = accountRef.current;
      if (event.key === "Escape" && account?.open) {
        closeAccountMenu();
        account.querySelector<HTMLElement>("summary")?.focus();
        return;
      }
      if (event.key === "Escape" && !event.defaultPrevented) {
        setMobileMenuOpen(false);
      }
    };
    document.addEventListener("pointerdown", closeOutside);
    document.addEventListener("keydown", closeOnEscape);
    return () => {
      document.removeEventListener("pointerdown", closeOutside);
      document.removeEventListener("keydown", closeOnEscape);
    };
  }, []);

  // The drawer on a phone covers the page: the page waits behind it, and the keyboard starts in
  // the drawer and returns to the button that opened it. A wide window has no drawer.
  const menuButtonRef = React.useRef<HTMLButtonElement | null>(null);
  const wasOpen = React.useRef(false);
  React.useEffect(() => {
    if (mobileMenuOpen) {
      document.getElementById("primary-navigation")?.querySelector("a")?.focus();
    } else if (wasOpen.current) {
      menuButtonRef.current?.focus({ preventScroll: true });
    }
    wasOpen.current = mobileMenuOpen;
  }, [mobileMenuOpen]);
  React.useEffect(() => {
    const wide = window.matchMedia("(min-width: 48rem)");
    const closeWhenWide = (): void => {
      if (wide.matches) {
        setMobileMenuOpen(false);
      }
    };
    wide.addEventListener("change", closeWhenWide);
    return () => {
      wide.removeEventListener("change", closeWhenWide);
    };
  }, []);

  const collapseLabel = navCollapsed
    ? intl.formatMessage({ id: "nav.expand", defaultMessage: "Show the side panel" })
    : intl.formatMessage({ id: "nav.collapse", defaultMessage: "Hide the side panel" });

  return (
    <TooltipProvider>
      <WorkspaceProvider>
        <div
          className={`app-shell${signedIn ? "" : " app-shell--signed-out"}`}
          data-nav={signedIn && navCollapsed ? "collapsed" : "open"}
        >
          <SkipLink href="#main-content" />
          {signedIn ? <CommandPalette /> : null}

          {signedIn ? (
            <aside className="app-nav" data-testid="app-nav">
              <div className="app-nav__bar">
                <button
                  ref={menuButtonRef}
                  type="button"
                  className="icon-button app-nav__toggle"
                  aria-expanded={mobileMenuOpen}
                  aria-controls="primary-navigation"
                  aria-label={intl.formatMessage({ id: "nav.menuOpen" })}
                  onClick={() => {
                    setMobileMenuOpen((prev) => !prev);
                  }}
                >
                  <Menu size={20} aria-hidden="true" />
                </button>
              </div>
              {mobileMenuOpen ? (
                <button
                  type="button"
                  className="app-nav__scrim"
                  aria-label={intl.formatMessage({ id: "nav.menuClose" })}
                  onClick={closeMenu}
                >
                  <X size={20} aria-hidden="true" />
                </button>
              ) : null}

              <nav
                id="primary-navigation"
                aria-label="Primary"
                data-mobile-open={mobileMenuOpen ? "true" : "false"}
                className="app-nav__menu"
              >
                <div className="app-rail">
                  <Link to="/" className="app-rail__logo" aria-label="Uggla" onClick={closeMenu}>
                    <img src="/icon-192.png" alt="" width={40} height={40} />
                  </Link>
                  <ul className="app-rail__list">{RAIL_ITEMS.map(renderRailItem)}</ul>
                  <div className="app-nav__footer">
                    {/* Said aloud always; shown only when there is something wrong. */}
                    <div className={wsState === "connected" ? "sr-only" : "app-nav__status"}>
                      <span className="conn" data-state={wsState} data-testid="ws-status-badge">
                        {wsLabel}
                      </span>
                    </div>
                    <Tooltip content={collapseLabel} side="right">
                      <button
                        type="button"
                        className="icon-button app-nav__collapse"
                        aria-expanded={!navCollapsed}
                        aria-controls="chat-panel"
                        aria-label={collapseLabel}
                        onClick={toggleNavCollapsed}
                      >
                        {navCollapsed ? (
                          <PanelLeftOpen size={19} strokeWidth={1.75} aria-hidden="true" />
                        ) : (
                          <PanelLeftClose size={19} strokeWidth={1.75} aria-hidden="true" />
                        )}
                      </button>
                    </Tooltip>
                    <details className="app-nav__account" ref={accountRef}>
                      <summary
                        className="app-nav__account-trigger"
                        data-testid="app-account-trigger"
                      >
                        {initialsOf(accountName)}{" "}
                        <span className="sr-only">
                          {intl.formatMessage(
                            { id: "shell.accountMenu", defaultMessage: "Account menu, {name}" },
                            { name: accountName },
                          )}
                        </span>
                      </summary>
                      <div className="account-menu" data-testid="app-account-menu">
                        {loginEnabled ? (
                          <Link
                            to="/auth"
                            className="account-menu__who"
                            data-testid="nav-auth"
                            aria-current={isAuthRoute ? "page" : undefined}
                            onClick={closeMenu}
                          >
                            <span className="account-menu__name">{accountName}</span>
                            <span className="account-menu__sub">
                              <FormattedMessage
                                id="shell.yourAccount"
                                defaultMessage="Your account"
                              />
                            </span>
                          </Link>
                        ) : (
                          <div className="account-menu__who">
                            <span className="account-menu__name">{accountName}</span>
                            <span className="account-menu__sub">
                              <FormattedMessage
                                id="shell.signedInHere"
                                defaultMessage="Signed in on this computer"
                              />
                            </span>
                          </div>
                        )}
                        <Link
                          to="/settings"
                          className="account-menu__item"
                          data-testid="nav-settings"
                          aria-current={SETTINGS_PATHS.includes(currentPath) ? "page" : undefined}
                          onClick={closeMenu}
                        >
                          <Settings size={19} aria-hidden="true" />
                          <FormattedMessage id="nav.settings" defaultMessage="Settings" />
                        </Link>
                        <ThemeSwitch />
                        {loginEnabled && !isAuthRoute ? (
                          <button
                            type="button"
                            className="account-menu__item"
                            data-testid="sign-out-button"
                            disabled={isSigningOut}
                            onClick={() => {
                              closeMenu();
                              void handleSignOut();
                            }}
                          >
                            <LogOut size={19} aria-hidden="true" />
                            <FormattedMessage id="nav.signOut" />
                          </button>
                        ) : null}
                      </div>
                    </details>
                  </div>
                </div>
                <div id="chat-panel" className="app-panel">
                  <ConversationList
                    onOpen={() => {
                      closeMenu();
                      if (!CHAT_PATHS.includes(currentPath)) {
                        void navigate({ to: "/chat" });
                      }
                    }}
                  />
                </div>
              </nav>
            </aside>
          ) : null}

          <div className="app-main" inert={mobileMenuOpen}>
            {notificationsOpen ? (
              <section
                id="shell-notifications-panel"
                aria-label={intl.formatMessage({
                  id: "shell.notificationsPanelLabel",
                  defaultMessage: "Notifications",
                })}
              >
                <Card
                  title={intl.formatMessage({
                    id: "shell.notificationsTitle",
                    defaultMessage: "In-app notifications",
                  })}
                  headerActions={
                    <Button
                      variant="ghost"
                      size="sm"
                      onClick={() => {
                        setNotificationsOpen(false);
                      }}
                    >
                      <FormattedMessage id="common.close" />
                    </Button>
                  }
                >
                  {notifications.length === 0 ? (
                    <p>
                      <FormattedMessage
                        id="shell.notificationsEmpty"
                        defaultMessage="No notifications."
                      />
                    </p>
                  ) : (
                    <div className="stack">
                      {notifications.map((note) => (
                        <Banner
                          key={note.id}
                          variant={note.severity}
                          title={note.title}
                          actions={
                            <div className="cluster">
                              {note.route ? (
                                <Button asChild variant="secondary" size="sm">
                                  <Link
                                    to={note.route as AppRoutePath}
                                    onClick={() => {
                                      setNotificationsOpen(false);
                                    }}
                                  >
                                    <FormattedMessage
                                      id="shell.openNotificationRoute"
                                      defaultMessage="Open"
                                    />
                                  </Link>
                                </Button>
                              ) : null}
                              <Button
                                variant="ghost"
                                size="sm"
                                onClick={() => {
                                  dismissNotification(note.id);
                                }}
                              >
                                <FormattedMessage
                                  id="shell.dismissNotification"
                                  defaultMessage="Dismiss"
                                />
                              </Button>
                            </div>
                          }
                        >
                          <p>{note.detail}</p>
                          <p>{formatExplicitTimestamp(note.createdAt, timeZone)}</p>
                        </Banner>
                      ))}
                    </div>
                  )}
                </Card>
              </section>
            ) : null}

            {sessionExpired && !isAuthRoute ? (
              <Banner
                variant="warning"
                role="alert"
                data-testid="session-expired-banner"
                title={<FormattedMessage id="auth.sessionExpired" />}
                actions={
                  <Button asChild variant="secondary" size="sm">
                    <Link to="/auth">
                      <FormattedMessage id="auth.signInTitle" />
                    </Link>
                  </Button>
                }
              />
            ) : null}

            {signedIn && !isAuthRoute ? <UpdateBanner /> : null}

            <main
              id="main-content"
              tabIndex={-1}
              className={`app-content${CHAT_PATHS.includes(currentPath) && signedIn ? " app-content--chat" : ""}`}
            >
              {signedIn && section ? (
                <SectionTabs
                  section={section}
                  currentPath={currentPath}
                  actions={
                    section.id === "work" ? (
                      <Button
                        type="button"
                        variant="secondary"
                        aria-expanded={notificationsOpen}
                        aria-controls="shell-notifications-panel"
                        onClick={() => {
                          setNotificationsOpen((prev) => !prev);
                        }}
                      >
                        <Bell size={16} aria-hidden="true" />
                        <FormattedMessage
                          id="shell.notificationsButton"
                          defaultMessage="Notifications ({count})"
                          values={{ count: notifications.length }}
                        />
                      </Button>
                    ) : undefined
                  }
                />
              ) : null}
              {/* Keyed so a new page fades in; the chat pages share one key so moving between
                  them keeps the conversation. */}
              <React.Suspense
                key={CHAT_PATHS.includes(currentPath) ? "chat" : currentPath}
                fallback={<RouteLoadingFallback />}
              >
                {children ?? <Outlet />}
              </React.Suspense>
            </main>
          </div>
        </div>
      </WorkspaceProvider>
    </TooltipProvider>
  );
}

const rootRoute = createRootRoute({
  component: AppShell,
});

const indexRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/",
  component: HomeRouteView,
});

const authRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/auth",
  component: AuthRouteView,
});

const botsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/bots",
  component: () => (
    <ProtectedRoute>
      <LazyBotsAndChatView />
    </ProtectedRoute>
  ),
});

/** A bot's computer has the bot's id, so the page follows the bot selected in the sidebar. */
function SelectedBotLiveView(): React.ReactElement {
  const { selectedBot } = useWorkspace();
  return (
    <LazyLiveViewPanel
      key={selectedBot?.id ?? "none"}
      {...(selectedBot ? { sandboxId: selectedBot.id, botName: selectedBot.name } : {})}
    />
  );
}

const chatRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/chat",
  component: () => (
    <ProtectedRoute>
      <LazyBotsAndChatView />
    </ProtectedRoute>
  ),
});

const liveViewRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/liveview",
  component: () => (
    <ProtectedRoute>
      <SelectedBotLiveView />
    </ProtectedRoute>
  ),
});

const approvalsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/approvals",
  component: () => (
    <ProtectedRoute>
      <LazyApprovalsView />
    </ProtectedRoute>
  ),
});

const routinesRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/routines",
  component: () => (
    <ProtectedRoute>
      <LazyRoutinesView />
    </ProtectedRoute>
  ),
});

const workRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/work",
  component: () => (
    <ProtectedRoute>
      <LazyWorkView />
    </ProtectedRoute>
  ),
});

const pagesRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/pages",
  component: () => (
    <ProtectedRoute>
      <LazyPagesView />
    </ProtectedRoute>
  ),
});

const filesRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/files",
  component: () => (
    <ProtectedRoute>
      <LazyArtifactsView />
    </ProtectedRoute>
  ),
});

const memoryRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/memory",
  component: () => (
    <ProtectedRoute>
      <LazyMemoryView />
    </ProtectedRoute>
  ),
});

const skillsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/skills",
  component: () => (
    <ProtectedRoute>
      <LazySkillsView />
    </ProtectedRoute>
  ),
});

const usageRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/usage",
  component: () => (
    <ProtectedRoute>
      <SettingsShell current="/usage">
        <LazyUsageView />
      </SettingsShell>
    </ProtectedRoute>
  ),
});

const vaultRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/vault",
  component: () => (
    <ProtectedRoute>
      <SettingsShell current="/vault">
        <LazyVaultView />
      </SettingsShell>
    </ProtectedRoute>
  ),
});

const connectorsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/connectors",
  component: () => (
    <ProtectedRoute>
      <SettingsShell current="/connectors">
        <LazyConnectorsView />
      </SettingsShell>
    </ProtectedRoute>
  ),
});

const settingsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/settings",
  component: () => (
    <ProtectedRoute>
      <SettingsView />
    </ProtectedRoute>
  ),
});

const routeTree = rootRoute.addChildren([
  indexRoute,
  authRoute,
  botsRoute,
  chatRoute,
  liveViewRoute,
  approvalsRoute,
  routinesRoute,
  pagesRoute,
  filesRoute,
  memoryRoute,
  workRoute,
  skillsRoute,
  usageRoute,
  vaultRoute,
  connectorsRoute,
  settingsRoute,
]);

const TRUSTED_HTML_ALLOWED_TAGS: string[] = [
  "p",
  "br",
  "strong",
  "em",
  "code",
  "pre",
  "ul",
  "ol",
  "li",
  "blockquote",
  "a",
  "h1",
  "h2",
  "h3",
  "h4",
  "table",
  "thead",
  "tbody",
  "tr",
  "th",
  "td",
];

const TRUSTED_HTML_ALLOWED_ATTR: string[] = ["href", "title", "target", "rel"];

interface TrustedTypePolicyFactoryLike {
  readonly defaultPolicy?: unknown;
  createPolicy(
    policyName: string,
    policyOptions: {
      readonly createHTML?: (input: string) => string;
    },
  ): unknown;
}

function ensureDefaultTrustedTypesPolicy(): void {
  if (typeof window === "undefined") {
    return;
  }
  const win = window as unknown as {
    readonly trustedTypes?: TrustedTypePolicyFactoryLike;
  };
  const tt = win.trustedTypes;
  if (!tt || tt.defaultPolicy) {
    return;
  }
  try {
    tt.createPolicy("default", {
      createHTML: (dirty: string) =>
        DOMPurify.sanitize(dirty, {
          ALLOWED_TAGS: TRUSTED_HTML_ALLOWED_TAGS,
          ALLOWED_ATTR: TRUSTED_HTML_ALLOWED_ATTR,
          FORBID_TAGS: [
            "script",
            "style",
            "iframe",
            "object",
            "embed",
            "form",
            "input",
            "svg",
            "math",
          ],
          FORBID_ATTR: ["style", "onerror", "onload", "onclick", "onmouseover"],
          ALLOW_DATA_ATTR: false,
          ALLOW_ARIA_ATTR: false,
          ALLOW_UNKNOWN_PROTOCOLS: false,
        }),
    });
  } catch {
    // Policy already registered or TrustedTypes unavailable.
  }
}

export function createAppRouter(history?: RouterHistory) {
  ensureDefaultTrustedTypesPolicy();
  const resolvedHistory =
    history ??
    (typeof window !== "undefined"
      ? createBrowserHistory()
      : createMemoryHistory({ initialEntries: ["/"] }));

  return createRouter({
    routeTree,
    history: resolvedHistory,
    // One screen failing keeps the navigation and offers to try that screen again.
    defaultErrorComponent: ({ error, reset }) => <CrashScreen error={error} onRetry={reset} />,
    defaultNotFoundComponent: () => (
      <Banner variant="warning" role="status" title={<FormattedMessage id="error.notFound" />} />
    ),
  });
}

export type AppRouter = ReturnType<typeof createAppRouter>;
