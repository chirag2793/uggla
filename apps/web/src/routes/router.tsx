import * as React from "react";
import DOMPurify from "dompurify";
import { useSurfaceLens } from "../components/GlassLens";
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
import {
  Bell,
  Brain,
  Files,
  Sparkles,
  CalendarClock,
  ChevronUp,
  Ellipsis,
  Gauge,
  KeyRound,
  Lock,
  LogOut,
  Menu,
  MessageSquare,
  PanelLeftClose,
  PanelLeftOpen,
  FileText,
  Monitor,
  Plug,
  Settings,
  ShieldCheck,
  User,
  X,
  type LucideIcon,
} from "lucide-react";
import { FormattedMessage, useIntl } from "react-intl";
import { Badge, Banner, Button, Card, SkipLink, TooltipProvider, Tooltip } from "../components/ui";
import { useSlidingIndicator } from "../components/glass/indicator";
import { BrandMark } from "../components/BrandMark";
import { ThemeToggleButton } from "../components/ThemeToggle";
import { CrashScreen } from "../components/ErrorBoundary";
import { usePendingApprovals } from "../features/approvals/usePendingApprovals";
import { AuthView } from "../features/auth/AuthView";
import { CommandPalette } from "../features/chat/CommandPalette";
import { ConversationList } from "../features/chat/ConversationList";
import { useWorkspace, WorkspaceProvider } from "../features/chat/workspace";
import { UpdateBanner } from "../features/settings/UpdateBanner";
import { SettingsView } from "../features/settings/SettingsView";
import { formatExplicitTimestamp } from "../i18n";
import { useUgglaApp } from "../state/sessionStore";
import { useAdvancedMode } from "../state/interfaceMode";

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

export type AppRoutePath =
  | "/"
  | "/auth"
  | "/bots"
  | "/chat"
  | "/liveview"
  | "/approvals"
  | "/routines"
  | "/work"
  | "/pages"
  | "/files"
  | "/memory"
  | "/skills"
  | "/usage"
  | "/vault"
  | "/connectors"
  | "/settings";

interface NavItemConfig {
  readonly to: Exclude<AppRoutePath, "/">;
  readonly testId: string;
  readonly messageId: string;
  readonly icon: LucideIcon;
  readonly requiredRoles?: readonly string[];
}

const OPERATORS = ["owner", "admin", "operator"] as const;
const ADMINS = ["owner", "admin"] as const;

const WORK_ITEMS: readonly NavItemConfig[] = [
  { to: "/chat", testId: "nav-chat", messageId: "nav.chat", icon: MessageSquare },
  {
    to: "/approvals",
    testId: "nav-approvals",
    messageId: "nav.approvals",
    icon: ShieldCheck,
    requiredRoles: OPERATORS,
  },
  {
    to: "/liveview",
    testId: "nav-liveview",
    messageId: "nav.liveView",
    icon: Monitor,
    requiredRoles: OPERATORS,
  },
  { to: "/routines", testId: "nav-routines", messageId: "nav.routines", icon: CalendarClock },
  { to: "/work", testId: "nav-work", messageId: "nav.work", icon: Bell },
  { to: "/pages", testId: "nav-pages", messageId: "nav.pages", icon: FileText },
  { to: "/files", testId: "nav-files", messageId: "nav.files", icon: Files },
  { to: "/memory", testId: "nav-memory", messageId: "nav.memory", icon: Brain },
  { to: "/skills", testId: "nav-skills", messageId: "nav.skills", icon: Sparkles },
];

const MANAGE_ITEMS: readonly NavItemConfig[] = [
  { to: "/usage", testId: "nav-usage", messageId: "nav.usage", icon: Gauge },
  {
    to: "/vault",
    testId: "nav-vault",
    messageId: "nav.vault",
    icon: KeyRound,
    requiredRoles: ADMINS,
  },
  {
    to: "/connectors",
    testId: "nav-connectors",
    messageId: "nav.connectors",
    icon: Plug,
    requiredRoles: ADMINS,
  },
];

const CHAT_PATHS: readonly string[] = ["/", "/chat", "/bots"];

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
  const navRef = React.useRef<HTMLElement | null>(null);
  const navLens = useSurfaceLens();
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
  const manageRef = React.useRef<HTMLDetailsElement | null>(null);
  const accountRef = React.useRef<HTMLDetailsElement | null>(null);
  const navLinksRef = React.useRef<HTMLDivElement | null>(null);
  const navIndicatorRef = React.useRef<HTMLSpanElement | null>(null);
  const closeAccountMenu = (): void => {
    accountRef.current?.removeAttribute("open");
  };
  useSlidingIndicator(navLinksRef, navIndicatorRef, {
    selected: '.app-nav__link[aria-current="page"]',
    item: ".app-nav__link",
  });
  const toggleNavCollapsed = (): void => {
    setNavCollapsed((prev) => {
      const next = !prev;
      if (next) {
        manageRef.current?.removeAttribute("open");
      }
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

  const advancedMode = useAdvancedMode();
  // Simple shows what a person needs to get work done. A page that is open stays listed.
  const ADVANCED_ONLY: readonly string[] = ["/liveview", "/usage", "/vault"];
  const shown = (items: readonly NavItemConfig[]): readonly NavItemConfig[] =>
    items.filter(
      (item) => advancedMode || !ADVANCED_ONLY.includes(item.to) || item.to === currentPath,
    );

  const renderNavItem = (item: NavItemConfig): React.ReactElement => {
    const Icon = item.icon;
    const isActive =
      currentPath === item.to || (item.to === "/chat" && CHAT_PATHS.includes(currentPath));
    const isRoleRestricted = Boolean(item.requiredRoles) && !hasRole(item.requiredRoles ?? []);
    const showCount = item.to === "/approvals" && pendingCount > 0;

    return (
      <li key={item.to}>
        <Link
          to={item.to}
          data-testid={item.testId}
          data-label={intl.formatMessage({ id: item.messageId })}
          aria-current={isActive ? "page" : undefined}
          aria-describedby={showCount ? "nav-pending-approvals" : undefined}
          className="app-nav__link"
          onClick={() => {
            setMobileMenuOpen(false);
          }}
        >
          <Icon size={18} aria-hidden="true" />
          <span>
            <FormattedMessage id={item.messageId} />
          </span>
          {showCount ? (
            <span className="app-nav__trailing app-nav__count" aria-hidden="true">
              {pendingCount}
            </span>
          ) : null}
          {isRoleRestricted ? (
            <span className="app-nav__trailing">
              <Badge
                variant="neutral"
                aria-label={intl.formatMessage({
                  id: "shell.roleRestrictedBadge",
                  defaultMessage: "Role restricted",
                })}
              >
                <Lock size={12} aria-hidden="true" />
              </Badge>
            </span>
          ) : null}
        </Link>
        {showCount ? (
          <span id="nav-pending-approvals" className="sr-only">
            <FormattedMessage
              id="nav.pendingApprovals"
              defaultMessage="{count} pending"
              values={{ count: pendingCount }}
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
  const closeMenu = (): void => {
    setMobileMenuOpen(false);
    closeAccountMenu();
  };
  // Folded, picking a page (or folding the panel) closes the pop-out before paint.
  React.useLayoutEffect(() => {
    if (navCollapsed) {
      manageRef.current?.removeAttribute("open");
    }
  }, [navCollapsed, currentPath]);
  React.useEffect(() => {
    closeAccountMenu();
  }, [currentPath]);
  React.useEffect(() => {
    const closeOutside = (event: PointerEvent): void => {
      const target = event.target as Element;
      if (
        accountRef.current?.open &&
        !accountRef.current.contains(target) &&
        !target.closest(".theme-toggle__menu")
      ) {
        closeAccountMenu();
      }
    };
    const closeOnEscape = (event: KeyboardEvent): void => {
      const account = accountRef.current;
      if (event.key === "Escape" && account?.open) {
        closeAccountMenu();
        account.querySelector<HTMLElement>("summary")?.focus();
      }
    };
    document.addEventListener("pointerdown", closeOutside);
    document.addEventListener("keydown", closeOnEscape);
    return () => {
      document.removeEventListener("pointerdown", closeOutside);
      document.removeEventListener("keydown", closeOnEscape);
    };
  }, []);
  React.useEffect(() => {
    if (!navCollapsed) {
      return;
    }
    const closeOutside = (event: MouseEvent): void => {
      const group = manageRef.current;
      if (group?.open === true && !group.contains(event.target as Node)) {
        group.removeAttribute("open");
      }
    };
    document.addEventListener("mousedown", closeOutside);
    return () => {
      document.removeEventListener("mousedown", closeOutside);
    };
  }, [navCollapsed]);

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
            <aside className="app-nav" data-testid="app-nav" ref={navRef} {...navLens.surfaceProps}>
              {navLens.filterElement}
              <div className="app-nav__brand">
                <Link to="/" className="app-nav__logo" onClick={closeMenu}>
                  <BrandMark />
                  <span>Uggla</span>
                </Link>

                <Tooltip
                  content={
                    navCollapsed
                      ? intl.formatMessage({
                          id: "nav.expand",
                          defaultMessage: "Show the side panel",
                        })
                      : intl.formatMessage({
                          id: "nav.collapse",
                          defaultMessage: "Hide the side panel",
                        })
                  }
                >
                  <button
                    type="button"
                    className="icon-button app-nav__collapse"
                    aria-expanded={!navCollapsed}
                    aria-controls="primary-navigation"
                    aria-label={
                      navCollapsed
                        ? intl.formatMessage({
                            id: "nav.expand",
                            defaultMessage: "Show the side panel",
                          })
                        : intl.formatMessage({
                            id: "nav.collapse",
                            defaultMessage: "Hide the side panel",
                          })
                    }
                    onClick={toggleNavCollapsed}
                  >
                    {navCollapsed ? (
                      <PanelLeftOpen size={18} aria-hidden="true" />
                    ) : (
                      <PanelLeftClose size={18} aria-hidden="true" />
                    )}
                  </button>
                </Tooltip>
                <Tooltip
                  content={
                    mobileMenuOpen
                      ? intl.formatMessage({ id: "nav.menuClose" })
                      : intl.formatMessage({ id: "nav.menuOpen" })
                  }
                >
                  <button
                    type="button"
                    className="icon-button app-nav__toggle"
                    aria-expanded={mobileMenuOpen}
                    aria-controls="primary-navigation"
                    aria-label={
                      mobileMenuOpen
                        ? intl.formatMessage({ id: "nav.menuClose" })
                        : intl.formatMessage({ id: "nav.menuOpen" })
                    }
                    onClick={() => {
                      setMobileMenuOpen((prev) => !prev);
                    }}
                  >
                    {mobileMenuOpen ? (
                      <X size={18} aria-hidden="true" />
                    ) : (
                      <Menu size={18} aria-hidden="true" />
                    )}
                  </button>
                </Tooltip>
              </div>

              <nav
                id="primary-navigation"
                aria-label="Primary"
                data-mobile-open={mobileMenuOpen ? "true" : "false"}
                className="app-nav__menu"
              >
                <ConversationList
                  onOpen={() => {
                    closeMenu();
                    if (!CHAT_PATHS.includes(currentPath)) {
                      void navigate({ to: "/chat" });
                    }
                  }}
                />
                {/* Scrolls on its own when the window is short, so the footer stays put. */}
                <div ref={navLinksRef} className="app-nav__links">
                  <span ref={navIndicatorRef} className="app-nav__indicator" aria-hidden="true" />
                  <ul className="app-nav__list">
                    {shown(WORK_ITEMS).map(renderNavItem)}
                  </ul>
                  <details
                    ref={manageRef}
                    className="app-nav__manage"
                    // Folded, the group is a pop-out menu from the dots, closed until asked for.
                    open={
                      (!navCollapsed && MANAGE_ITEMS.some((item) => item.to === currentPath)) ||
                      undefined
                    }
                  >
                    <summary
                      className="app-nav__link"
                      data-label={intl.formatMessage({
                        id: "nav.manage",
                        defaultMessage: "Manage",
                      })}
                    >
                      <Ellipsis size={18} aria-hidden="true" />
                      <span>
                        <FormattedMessage id="nav.manage" defaultMessage="Manage" />
                      </span>
                    </summary>
                    <ul className="app-nav__list">{shown(MANAGE_ITEMS).map(renderNavItem)}</ul>
                  </details>
                </div>
                <div className="app-nav__footer">
                  <div className="app-nav__status">
                    <span className="conn" data-state={wsState} data-testid="ws-status-badge">
                      {wsLabel}
                    </span>
                  </div>
                  <details className="app-nav__account" ref={accountRef}>
                    <summary
                      className="app-nav__account-trigger"
                      data-testid="app-account-trigger"
                    >
                      <User size={17} aria-hidden="true" />
                      <span>{session?.display_name ?? session?.org_id ?? "Uggla"}</span>
                      <ChevronUp size={15} aria-hidden="true" />
                    </summary>
                    <div className="app-nav__account-menu" data-testid="app-account-menu">
                      <div className="app-nav__account-heading">
                        {session?.display_name ?? session?.org_id ?? "Uggla"}
                      </div>
                      {loginEnabled ? (
                        <Link
                          to="/auth"
                          className="app-nav__account-link"
                          data-testid="nav-auth"
                          aria-current={isAuthRoute ? "page" : undefined}
                          onClick={closeMenu}
                        >
                          <User size={16} aria-hidden="true" />
                          <FormattedMessage id="nav.account" defaultMessage="Account" />
                        </Link>
                      ) : null}
                      <Link
                        to="/settings"
                        className="app-nav__account-link"
                        data-testid="nav-settings"
                        aria-current={currentPath === "/settings" ? "page" : undefined}
                        onClick={closeMenu}
                      >
                        <Settings size={16} aria-hidden="true" />
                        <FormattedMessage id="nav.settings" defaultMessage="Settings" />
                      </Link>
                      <div className="app-nav__account-tool">
                        <span>
                          <FormattedMessage
                            id="shell.themeMenu"
                            defaultMessage="Choose a theme"
                          />
                        </span>
                        <ThemeToggleButton />
                      </div>
                      <button
                        type="button"
                        className="app-nav__account-link"
                        aria-expanded={notificationsOpen}
                        aria-controls="shell-notifications-panel"
                        onClick={() => {
                          setNotificationsOpen((prev) => !prev);
                          closeMenu();
                        }}
                      >
                        <Bell size={16} aria-hidden="true" />
                        <FormattedMessage
                          id="shell.notificationsButton"
                          defaultMessage="Notifications ({count})"
                          values={{ count: notifications.length }}
                        />
                        {notifications.length > 0 ? (
                          <span className="app-nav__count">{notifications.length}</span>
                        ) : null}
                      </button>
                      {loginEnabled && !isAuthRoute ? (
                        <Button
                          type="button"
                          variant="ghost"
                          className="app-nav__account-link app-nav__account-signout"
                          data-testid="sign-out-button"
                          disabled={isSigningOut}
                          onClick={() => {
                            closeMenu();
                            void handleSignOut();
                          }}
                        >
                          <LogOut size={16} aria-hidden="true" />
                          <FormattedMessage id="nav.signOut" />
                        </Button>
                      ) : null}
                    </div>
                  </details>
                </div>
              </nav>
            </aside>
          ) : null}

          <div className="app-main">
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
      <LazyUsageView />
    </ProtectedRoute>
  ),
});

const vaultRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/vault",
  component: () => (
    <ProtectedRoute>
      <LazyVaultView />
    </ProtectedRoute>
  ),
});

const connectorsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/connectors",
  component: () => (
    <ProtectedRoute>
      <LazyConnectorsView />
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
