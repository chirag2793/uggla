import * as React from "react";
import { flushSync } from "react-dom";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { createApiClient, type UgglaApiClient } from "../api/client";
import { UgglaWsClient, type WsConnectionState } from "../api/wsClient";
import type { PolicyLockState, UiSession } from "../api/types";
import { AppIntlProvider, detectLocale, getBrowserTimeZone, resolveTimeZone } from "../i18n";
import { LOGIN_ENABLED } from "../features/auth/flags";
import { GlassThemeProvider } from "../components/GlassThemeProvider";
import {
  applyTheme,
  DEFAULT_THEME_CHOICE,
  followsSystem,
  isThemeChoice,
  prefersReducedMotion,
  resolveThemeChoice,
  watchSystemTheme,
  type ThemeChoice,
  type ThemeName,
} from "../tokens/themes";

export const PREF_THEME_KEY = "uggla.theme";
export const PREF_TIMEZONE_KEY = "uggla.timezone";
export const PREF_DENSITY_KEY = "uggla.density";

export type UiDensity = "comfortable" | "compact";

export interface InAppNotification {
  readonly id: string;
  readonly title: string;
  readonly detail: string;
  readonly severity: "info" | "warning" | "danger";
  readonly createdAt: string;
  readonly route?: string;
}

export interface UgglaAppContextValue {
  readonly api: UgglaApiClient;
  readonly ws: UgglaWsClient;
  readonly loginEnabled: boolean;
  readonly session: UiSession | null;
  readonly sessionLoading: boolean;
  readonly sessionExpired: boolean;
  readonly setSession: (session: UiSession | null) => void;
  readonly refreshSession: () => Promise<UiSession | null>;
  readonly signOut: () => Promise<void>;
  readonly wsState: WsConnectionState;
  readonly policyLock: PolicyLockState | null;
  readonly refreshPolicyLock: () => Promise<PolicyLockState | null>;
  readonly theme: ThemeName;
  /** `system` while the app follows the operating system; otherwise the theme the person picked. */
  readonly themeChoice: ThemeChoice;
  readonly setTheme: (theme: ThemeName) => void;
  readonly setThemeChoice: (choice: ThemeChoice) => void;
  readonly timeZone: string;
  readonly setTimeZone: (tz: string) => void;
  readonly density: UiDensity;
  readonly setDensity: (density: UiDensity) => void;
  readonly notifications: readonly InAppNotification[];
  readonly pushNotification: (n: Omit<InAppNotification, "id" | "createdAt">) => void;
  readonly dismissNotification: (id: string) => void;
  readonly hasRole: (allowedRoles: readonly string[]) => boolean;
}

const UgglaAppContext = React.createContext<UgglaAppContextValue | null>(null);

function safeReadStorage(key: string): string | null {
  try {
    return typeof window !== "undefined" ? window.localStorage.getItem(key) : null;
  } catch {
    return null;
  }
}

function safeWriteStorage(key: string, value: string): void {
  try {
    if (typeof window !== "undefined") {
      window.localStorage.setItem(key, value);
    }
  } catch {
    // Ignore storage quota/security errors.
  }
}

export interface UgglaAppProviderProps {
  readonly children?: React.ReactNode;
  readonly apiClient?: UgglaApiClient;
  readonly wsClient?: UgglaWsClient;
  readonly initialSession?: UiSession | null;
  readonly initialPolicyLock?: PolicyLockState | null;
  readonly loginEnabled?: boolean;
  readonly queryClient?: QueryClient;
}

/** Stands in for a signed-in user while login is switched off. */
const TESTING_SESSION: UiSession = {
  authenticated: true,
  edition: "local",
  subject_id: "local-testing",
  org_id: null,
  display_name: "Local testing",
  roles: ["owner"],
  device_id: null,
  device_bound: false,
  csrf_token: null,
  expires_at: null,
};

export function UgglaAppProvider({
  children,
  apiClient,
  wsClient,
  initialSession,
  initialPolicyLock,
  loginEnabled = LOGIN_ENABLED,
  queryClient: externalQueryClient,
}: UgglaAppProviderProps): React.ReactElement {
  const [queryClient] = React.useState(
    () =>
      externalQueryClient ??
      new QueryClient({
        defaultOptions: {
          queries: {
            retry: 1,
            staleTime: 5_000,
          },
        },
      }),
  );

  const [api] = React.useState<UgglaApiClient>(
    () =>
      apiClient ??
      createApiClient({
        onUnauthorized: () => {
          onUnauthorizedRef.current();
        },
      }),
  );
  const [ws] = React.useState<UgglaWsClient>(() => wsClient ?? new UgglaWsClient());

  const [session, setSessionState] = React.useState<UiSession | null>(
    initialSession !== undefined ? initialSession : loginEnabled ? null : TESTING_SESSION,
  );
  const sessionRef = React.useRef<UiSession | null>(session);
  sessionRef.current = session;
  const onUnauthorizedRef = React.useRef<() => void>(() => {});
  const [sessionLoading, setSessionLoading] = React.useState<boolean>(initialSession === undefined);
  const [sessionExpired, setSessionExpired] = React.useState<boolean>(false);
  const [wsState, setWsState] = React.useState<WsConnectionState>(() => ws.connectionState);
  const [policyLock, setPolicyLock] = React.useState<PolicyLockState | null>(
    initialPolicyLock ?? null,
  );

  const [themeChoice, setThemeChoiceState] = React.useState<ThemeChoice>(() => {
    const stored = safeReadStorage(PREF_THEME_KEY);
    // Nothing saved yet means glass that follows the system, and keeps following it when it
    // changes. A theme someone picked earlier (classic "system" included) is kept as it is.
    return isThemeChoice(stored) ? stored : DEFAULT_THEME_CHOICE;
  });
  const [systemTheme, setSystemTheme] = React.useState<ThemeName>(() =>
    resolveThemeChoice(themeChoice),
  );
  const theme = followsSystem(themeChoice) ? systemTheme : themeChoice;

  React.useEffect(() => {
    if (!followsSystem(themeChoice)) {
      return;
    }
    setSystemTheme(resolveThemeChoice(themeChoice));
    return watchSystemTheme(() => {
      setSystemTheme(resolveThemeChoice(themeChoice));
    });
  }, [themeChoice]);

  const [timeZone, setTimeZoneState] = React.useState<string>(() => {
    // An explicit choice from Settings wins; otherwise follow the browser's own zone
    // so timestamps match the user's clock instead of defaulting to UTC.
    const stored = safeReadStorage(PREF_TIMEZONE_KEY);
    return stored ? resolveTimeZone(stored) : getBrowserTimeZone();
  });

  const [density, setDensityState] = React.useState<UiDensity>(() => {
    const stored = safeReadStorage(PREF_DENSITY_KEY);
    return stored === "compact" ? "compact" : "comfortable";
  });

  const [notifications, setNotifications] = React.useState<InAppNotification[]>([]);

  React.useEffect(() => {
    applyTheme(theme);
  }, [theme]);

  React.useEffect(() => {
    return ws.onStateChange((next) => {
      setWsState(next);
    });
  }, [ws]);

  const setSession = React.useCallback(
    (next: UiSession | null) => {
      setSessionState((prev) => {
        if (prev?.authenticated && next && !next.authenticated) {
          setSessionExpired(true);
        } else if (next?.authenticated) {
          setSessionExpired(false);
        }
        sessionRef.current = next;
        return next;
      });
      if (next?.authenticated && next.csrf_token) {
        api.setCsrfToken(next.csrf_token);
      } else if (!next || !next.authenticated) {
        api.setCsrfToken(null);
      }
    },
    [api],
  );

  onUnauthorizedRef.current = () => {
    const current = sessionRef.current;
    if (loginEnabled && current?.authenticated) {
      ws.disconnect();
      setSession({
        authenticated: false,
        edition: current.edition,
        subject_id: null,
        org_id: null,
        display_name: null,
        roles: [],
        device_id: null,
        device_bound: false,
        csrf_token: null,
        expires_at: null,
      });
    }
  };

  React.useEffect(() => {
    if (
      typeof api.setOnUnauthorized === "function" &&
      typeof api.hasOnUnauthorized === "function" &&
      !api.hasOnUnauthorized()
    ) {
      api.setOnUnauthorized(() => {
        onUnauthorizedRef.current();
      });
    }
  }, [api]);

  const refreshPolicyLock = React.useCallback(async (): Promise<PolicyLockState | null> => {
    try {
      const state = await api.getPolicyLock();
      setPolicyLock(state);
      return state;
    } catch {
      return null;
    }
  }, [api]);

  const refreshSession = React.useCallback(async (): Promise<UiSession | null> => {
    setSessionLoading(true);
    try {
      const fetched = await api.getSession();
      const next = !loginEnabled && !fetched.authenticated ? TESTING_SESSION : fetched;
      setSession(next);
      if (next.authenticated) {
        await refreshPolicyLock();
      }
      return next;
    } catch {
      if (!loginEnabled) {
        setSession(TESTING_SESSION);
        return TESTING_SESSION;
      }
      setSessionState((prev) => {
        if (prev?.authenticated) {
          setSessionExpired(true);
        }
        return {
          authenticated: false,
          edition: prev?.edition ?? "local",
          subject_id: null,
          org_id: null,
          display_name: null,
          roles: [],
          device_id: null,
          device_bound: false,
          csrf_token: null,
          expires_at: null,
        };
      });
      return null;
    } finally {
      setSessionLoading(false);
    }
  }, [api, loginEnabled, refreshPolicyLock, setSession]);

  React.useEffect(() => {
    if (initialSession === undefined) {
      void refreshSession();
    } else if (initialSession?.authenticated && initialPolicyLock === undefined) {
      void refreshPolicyLock();
    }
  }, [initialPolicyLock, initialSession, refreshPolicyLock, refreshSession]);

  const signOut = React.useCallback(async (): Promise<void> => {
    try {
      await api.logout();
    } finally {
      ws.disconnect();
      try {
        window.sessionStorage.clear();
      } catch {
        // Ignore storage errors.
      }
      setSessionExpired(false);
      setSessionState({
        authenticated: false,
        edition: session?.edition ?? "local",
        subject_id: null,
        org_id: null,
        display_name: null,
        roles: [],
        device_id: null,
        device_bound: false,
        csrf_token: null,
        expires_at: null,
      });
      queryClient.clear();
    }
  }, [api, queryClient, session?.edition, ws]);

  const setThemeChoice = React.useCallback((next: ThemeChoice) => {
    const commit = (): void => {
      setThemeChoiceState(next);
      safeWriteStorage(PREF_THEME_KEY, next);
      applyTheme(resolveThemeChoice(next));
      if (followsSystem(next)) {
        setSystemTheme(resolveThemeChoice(next));
      }
    };
    const doc =
      typeof document !== "undefined"
        ? (document as Document & { startViewTransition?: (cb: () => void) => unknown })
        : null;
    const motionDisabled =
      doc?.documentElement.getAttribute("data-lg-reduce-motion") === "1" || prefersReducedMotion();
    if (doc && typeof doc.startViewTransition === "function" && !motionDisabled) {
      try {
        doc.startViewTransition(() => {
          flushSync(commit);
        });
        return;
      } catch {
        // Fallback synchronously if a transition cannot start.
      }
    }
    commit();
  }, []);

  const setTheme = React.useCallback(
    (next: ThemeName) => {
      setThemeChoice(next);
    },
    [setThemeChoice],
  );

  const setTimeZone = React.useCallback((next: string) => {
    const resolved = resolveTimeZone(next);
    setTimeZoneState(resolved);
    safeWriteStorage(PREF_TIMEZONE_KEY, resolved);
  }, []);

  const setDensity = React.useCallback((next: UiDensity) => {
    setDensityState(next);
    safeWriteStorage(PREF_DENSITY_KEY, next);
  }, []);

  const pushNotification = React.useCallback(
    (item: Omit<InAppNotification, "id" | "createdAt">) => {
      const id = `${String(Date.now())}-${Math.random().toString(36).slice(2, 8)}`;
      const entry: InAppNotification = {
        ...item,
        id,
        createdAt: new Date().toISOString(),
      };
      setNotifications((prev) => [entry, ...prev].slice(0, 20));
    },
    [],
  );

  const dismissNotification = React.useCallback((id: string) => {
    setNotifications((prev) => prev.filter((item) => item.id !== id));
  }, []);

  const hasRole = React.useCallback(
    (allowedRoles: readonly string[]): boolean => {
      if (!session?.authenticated) {
        return false;
      }
      if (allowedRoles.length === 0) {
        return true;
      }
      return session.roles.some((role) => allowedRoles.includes(role));
    },
    [session],
  );

  const value = React.useMemo<UgglaAppContextValue>(
    () => ({
      api,
      ws,
      loginEnabled,
      session,
      sessionLoading,
      sessionExpired,
      setSession,
      refreshSession,
      signOut,
      wsState,
      policyLock,
      refreshPolicyLock,
      theme,
      themeChoice,
      setTheme,
      setThemeChoice,
      timeZone,
      setTimeZone,
      density,
      setDensity,
      notifications,
      pushNotification,
      dismissNotification,
      hasRole,
    }),
    [
      api,
      ws,
      loginEnabled,
      session,
      sessionLoading,
      sessionExpired,
      setSession,
      refreshSession,
      signOut,
      wsState,
      policyLock,
      refreshPolicyLock,
      theme,
      themeChoice,
      setTheme,
      setThemeChoice,
      timeZone,
      setTimeZone,
      density,
      setDensity,
      notifications,
      pushNotification,
      dismissNotification,
      hasRole,
    ],
  );

  return (
    <QueryClientProvider client={queryClient}>
      <AppIntlProvider locale={detectLocale()} timeZone={timeZone}>
        <UgglaAppContext.Provider value={value}>
          <GlassThemeProvider theme={theme}>{children}</GlassThemeProvider>
        </UgglaAppContext.Provider>
      </AppIntlProvider>
    </QueryClientProvider>
  );
}

export function useUgglaApp(): UgglaAppContextValue {
  const ctx = React.useContext(UgglaAppContext);
  if (!ctx) {
    throw new Error("useUgglaApp must be used inside UgglaAppProvider");
  }
  return ctx;
}
