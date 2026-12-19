import * as React from "react";
import { useRouter } from "@tanstack/react-router";
import type { SurfaceName } from "../../api/types";
import { Cpu, Laptop, ShieldCheck, SlidersHorizontal, type LucideIcon } from "lucide-react";
import { useLiquidIndicator } from "../../components/glassyui/lib/liquid-motion";
import { FormattedMessage, useIntl } from "react-intl";
import {
  Banner,
  Button,
  Card,
  Select,
  Switch,
  type EnterprisePolicyLock,
  type SelectOption,
} from "../../components/ui";
import {
  detectLocale,
  formatExplicitTimestamp,
  LOCALE_NAMES,
  saveLocale,
  SUPPORTED_LOCALES,
} from "../../i18n";
import { isLookId, LOOK_IDS, setLook, useLook, type LookId } from "../../state/glassLook";
import { setInterfaceMode, useAdvancedMode } from "../../state/interfaceMode";
import { useUgglaApp, type UiDensity } from "../../state/sessionStore";
import { AboutCard } from "./AboutCard";
import { ComputersSection } from "./ComputersSection";
import { HarnessSelector } from "./HarnessSelector";
import { ModelKeyCard } from "./ModelKeyCard";
import { ModelsSection } from "./ModelsSection";
import { GlassControls } from "./GlassControls";
import { WallpaperPicker } from "./WallpaperPicker";
import {
  jobNotificationsEnabled,
  notificationsSupported,
  setJobNotifications,
} from "../tasks/notify";
import { THEMES, isThemeName, type ThemeName } from "../../tokens/themes";

const SUPPORTED_TIMEZONES = [
  "UTC",
  "Europe/Berlin",
  "Europe/London",
  "America/New_York",
  "America/Chicago",
  "America/Los_Angeles",
  "Asia/Kolkata",
  "Asia/Tokyo",
  "Australia/Sydney",
] as const;

interface SurfaceTogglesState {
  readonly local_pc_enabled: boolean;
  readonly chrome_ext_enabled: boolean;
  readonly cloud_stt_enabled: boolean;
  readonly windows_guest_enabled: boolean;
  readonly macos_guest_enabled: boolean;
  readonly guest_gpu_enabled: boolean;
  readonly require_verified_marketplace: boolean;
}

function createEnterprisePolicyLock(reason: string, policyId: string): EnterprisePolicyLock {
  return {
    policyName: "EnterprisePolicyLock",
    policyId,
    reason,
  };
}

type SettingsSection = "general" | "computers" | "models" | "surfaces";

const SECTIONS: readonly { readonly id: SettingsSection; readonly icon: LucideIcon }[] = [
  { id: "general", icon: SlidersHorizontal },
  { id: "computers", icon: Laptop },
  { id: "models", icon: Cpu },
  { id: "surfaces", icon: ShieldCheck },
];

function readSectionFromUrl(): SettingsSection {
  if (typeof window === "undefined") {
    return "general";
  }
  const wanted = new URLSearchParams(window.location.search).get("section");
  return SECTIONS.find((s) => s.id === wanted)?.id ?? "general";
}

interface SettingsRouterLike {
  subscribe?: (eventType: "onResolved", fn: () => void) => () => void;
  navigate?: (opts: {
    to: string;
    search?: Record<string, string>;
    replace?: boolean;
  }) => Promise<void> | void;
}

export function SettingsView(): React.ReactElement {
  const intl = useIntl();
  const router = useRouter({ warn: false }) as unknown as SettingsRouterLike | undefined;
  const settingsNavRef = React.useRef<HTMLElement | null>(null);
  const settingsIndicatorRef = React.useRef<HTMLSpanElement | null>(null);
  useLiquidIndicator(settingsNavRef, settingsIndicatorRef, {
    selected: '.settings__nav-item[aria-current="page"]',
    item: ".settings__nav-item",
    deformation: 0.65,
  });
  const [notifyJobs, setNotifyJobs] = React.useState(jobNotificationsEnabled);
  const [section, setSection] = React.useState<SettingsSection>(readSectionFromUrl);

  React.useEffect(() => {
    const syncFromUrl = (): void => {
      setSection(readSectionFromUrl());
    };
    window.addEventListener("popstate", syncFromUrl);
    const unsub = router?.subscribe?.("onResolved", syncFromUrl);
    return () => {
      window.removeEventListener("popstate", syncFromUrl);
      unsub?.();
    };
  }, [router]);

  const selectSection = (next: SettingsSection): void => {
    setSection(next);
    if (typeof router?.navigate === "function") {
      void router.navigate({
        to: "/settings",
        search: next === "general" ? {} : { section: next },
        replace: true,
      });
    }
  };
  const [modelsEpoch, setModelsEpoch] = React.useState(0);
  const {
    session,
    theme,
    setTheme,
    density,
    setDensity,
    timeZone,
    setTimeZone,
    policyLock,
    refreshPolicyLock,
    api,
  } = useUgglaApp();

  const [isRefreshingPolicy, setIsRefreshingPolicy] = React.useState(false);
  const [surfaceError, setSurfaceError] = React.useState<string | null>(null);
  const [surfaceState, setSurfaceState] = React.useState<SurfaceTogglesState>(() => ({
    local_pc_enabled: policyLock?.settings.local_pc_enabled ?? false,
    chrome_ext_enabled: policyLock?.settings.chrome_ext_enabled ?? false,
    cloud_stt_enabled: policyLock?.settings.cloud_stt_enabled ?? false,
    windows_guest_enabled: policyLock?.settings.windows_guest_enabled ?? false,
    macos_guest_enabled: policyLock?.settings.macos_guest_enabled ?? false,
    guest_gpu_enabled: policyLock?.settings.guest_gpu_enabled ?? false,
    require_verified_marketplace: policyLock?.lock.require_verified_marketplace ?? false,
  }));

  React.useEffect(() => {
    if (typeof document !== "undefined") {
      document.documentElement.setAttribute("data-density", density);
    }
  }, [density]);

  React.useEffect(() => {
    if (policyLock !== null) {
      setSurfaceState({
        local_pc_enabled: policyLock.lock.disable_local_pc
          ? false
          : policyLock.settings.local_pc_enabled,
        chrome_ext_enabled: policyLock.lock.disable_chrome_ext
          ? false
          : policyLock.settings.chrome_ext_enabled,
        cloud_stt_enabled: policyLock.lock.disable_cloud_stt
          ? false
          : policyLock.settings.cloud_stt_enabled,
        windows_guest_enabled: policyLock.lock.disable_windows_guest
          ? false
          : Boolean(policyLock.settings.windows_guest_enabled),
        macos_guest_enabled: policyLock.lock.disable_macos_guest
          ? false
          : Boolean(policyLock.settings.macos_guest_enabled),
        guest_gpu_enabled: policyLock.lock.disable_guest_gpu
          ? false
          : Boolean(policyLock.settings.guest_gpu_enabled),
        require_verified_marketplace: policyLock.lock.require_verified_marketplace,
      });
    }
  }, [policyLock]);

  React.useEffect(() => {
    if (policyLock === null && session?.authenticated) {
      void refreshPolicyLock();
    }
  }, [policyLock, refreshPolicyLock, session?.authenticated]);

  const themeOptions: readonly SelectOption[] = React.useMemo(
    () =>
      THEMES.map((id: ThemeName) => {
        const label = {
          light: intl.formatMessage({ id: "common.themeLight" }),
          dark: intl.formatMessage({ id: "common.themeDark" }),
          "high-contrast": intl.formatMessage({ id: "common.themeHighContrast" }),
          "glass-light": intl.formatMessage({
            id: "common.themeGlassLight",
            defaultMessage: "Glass light theme",
          }),
          "glass-dark": intl.formatMessage({
            id: "common.themeGlassDark",
            defaultMessage: "Glass dark theme",
          }),
        }[id];
        return { value: id, label };
      }),
    [intl],
  );

  const currentLook = useLook();
  const lookOptions: readonly SelectOption[] = React.useMemo(
    () =>
      LOOK_IDS.map((id: LookId) => {
        const label = {
          arctic: intl.formatMessage({
            id: "settings.look.arctic",
            defaultMessage: "Arctic Glass (Glacier cobalt)",
          }),
          obsidian: intl.formatMessage({
            id: "settings.look.obsidian",
            defaultMessage: "Obsidian Pearl (Graphite & indigo)",
          }),
          fjord: intl.formatMessage({
            id: "settings.look.fjord",
            defaultMessage: "Nordic Fjord (Pine teal)",
          }),
          iris: intl.formatMessage({
            id: "settings.look.iris",
            defaultMessage: "Twilight Iris (Royal violet)",
          }),
        }[id];
        return { value: id, label };
      }),
    [intl],
  );

  const densityOptions: readonly SelectOption[] = React.useMemo(
    () => [
      {
        value: "comfortable",
        label: intl.formatMessage({
          id: "settings.densityComfortable",
          defaultMessage: "Comfortable",
        }),
      },
      {
        value: "compact",
        label: intl.formatMessage({
          id: "settings.densityCompact",
          defaultMessage: "Compact",
        }),
      },
    ],
    [intl],
  );

  const timeZoneOptions: readonly SelectOption[] = React.useMemo(() => {
    const zones = new Set<string>(SUPPORTED_TIMEZONES);
    zones.add(timeZone);
    return Array.from(zones).map((zone) => ({
      value: zone,
      label: zone,
    }));
  }, [timeZone]);

  const previewTimestamp = React.useMemo(() => {
    return formatExplicitTimestamp("2026-12-07T10:30:00Z", timeZone);
  }, [timeZone]);

  const handleRefreshPolicy = async (): Promise<void> => {
    setIsRefreshingPolicy(true);
    try {
      await refreshPolicyLock();
    } finally {
      setIsRefreshingPolicy(false);
    }
  };

  const lock = policyLock?.lock;

  /** Saves a switch on the server; shows it at once and puts it back if saving fails. */
  const saveSurface = (
    surface: SurfaceName,
    field: "local_pc_enabled" | "cloud_stt_enabled",
    checked: boolean,
  ): void => {
    setSurfaceError(null);
    setSurfaceState((prev) => ({ ...prev, [field]: checked }));
    api
      .setSurface(surface, checked)
      .then(() => refreshPolicyLock())
      .catch((err: unknown) => {
        setSurfaceState((prev) => ({ ...prev, [field]: !checked }));
        setSurfaceError(err instanceof Error ? err.message : "Could not save the setting");
      });
  };

  const localPcLock = lock?.disable_local_pc
    ? createEnterprisePolicyLock(
        intl.formatMessage({
          id: "settings.policyLock.disableLocalPc",
          defaultMessage: "Local PC automation is disabled by server-enforced enterprise policy.",
        }),
        "disable_local_pc",
      )
    : undefined;

  const cloudSttLock = lock?.disable_cloud_stt
    ? createEnterprisePolicyLock(
        intl.formatMessage({
          id: "settings.policyLock.disableCloudStt",
          defaultMessage: "Cloud speech-to-text is disabled by server-enforced enterprise policy.",
        }),
        "disable_cloud_stt",
      )
    : undefined;

  const verifiedMarketplaceLock = lock?.require_verified_marketplace
    ? createEnterprisePolicyLock(
        intl.formatMessage({
          id: "settings.policyLock.requireVerifiedMarketplace",
          defaultMessage:
            "Verified-only connector marketplace is required by server-enforced enterprise policy.",
        }),
        "require_verified_marketplace",
      )
    : undefined;

  const hasAnyLock = Boolean(localPcLock || cloudSttLock || verifiedMarketplaceLock);

  const advancedMode = useAdvancedMode();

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
    <div className="settings">
      <nav
        ref={settingsNavRef}
        className="settings__nav"
        aria-label={intl.formatMessage({
          id: "settings.sectionsLabel",
          defaultMessage: "Settings sections",
        })}
      >
        <h1>
          <FormattedMessage id="nav.settings" />
        </h1>
        <span ref={settingsIndicatorRef} className="settings__nav-indicator" aria-hidden="true" />
        {SECTIONS.map(({ id, icon: Icon }) => (
          <button
            key={id}
            type="button"
            className="settings__nav-item"
            aria-current={section === id ? "page" : undefined}
            onClick={() => {
              selectSection(id);
            }}
          >
            <Icon size={16} aria-hidden="true" />
            {sectionLabel(id)}
          </button>
        ))}
      </nav>
      <div key={section} className="settings__body stack">
        {section === "computers" ? <ComputersSection /> : null}
        {section === "models" ? (
          <>
            <HarnessSelector
              onChanged={() => {
                setModelsEpoch((n) => n + 1);
              }}
            />
            <ModelKeyCard
              onChanged={() => {
                setModelsEpoch((n) => n + 1);
              }}
            />
            <ModelsSection key={modelsEpoch} />
          </>
        ) : null}
        {section === "general" ? (
          <>
            <Card
              title={intl.formatMessage({
                id: "settings.interfaceTitle",
                defaultMessage: "Interface",
              })}
            >
              <Switch
                id="interface-advanced"
                label={intl.formatMessage({
                  id: "settings.advancedLabel",
                  defaultMessage: "Advanced tools",
                })}
                description={intl.formatMessage({
                  id: "settings.advancedDescription",
                  defaultMessage: "Usage, Live View, Vault, and the full detail of each step.",
                })}
                checked={advancedMode}
                onCheckedChange={(checked) => {
                  setInterfaceMode(checked ? "advanced" : "simple");
                }}
              />
              <Switch
                id="notify-jobs"
                label={intl.formatMessage({
                  id: "settings.notifyJobsLabel",
                  defaultMessage: "Notify me about background jobs",
                })}
                description={intl.formatMessage({
                  id: "settings.notifyJobsDescription",
                  defaultMessage:
                    "A desktop notification when a job finishes, stops or needs your approval, while Uggla is in the background.",
                })}
                checked={notifyJobs}
                disabled={!notificationsSupported()}
                onCheckedChange={(checked) => {
                  void setJobNotifications(checked).then(setNotifyJobs);
                }}
              />
            </Card>

            <Card
              title={intl.formatMessage({
                id: "settings.appearanceTitle",
                defaultMessage: "Display & localization preferences",
              })}
              description={intl.formatMessage({
                id: "settings.appearanceDescription",
                defaultMessage:
                  "Customize theme contrast, layout density, and explicit timestamp time zone.",
              })}
            >
              <div className="stack">
                <Select
                  id="settings-theme-select"
                  label={intl.formatMessage({
                    id: "settings.themeLabel",
                    defaultMessage: "Color theme",
                  })}
                  options={themeOptions}
                  value={theme}
                  onValueChange={(nextValue) => {
                    if (isThemeName(nextValue)) {
                      setTheme(nextValue);
                    }
                  }}
                />

                <Select
                  id="settings-look-select"
                  label={intl.formatMessage({
                    id: "settings.lookLabel",
                    defaultMessage: "Appearance look",
                  })}
                  hint={intl.formatMessage({
                    id: "settings.lookHint",
                    defaultMessage:
                      "Sets the unified palette for buttons, focus rings, highlights, and glass backdrop.",
                  })}
                  options={lookOptions}
                  value={currentLook}
                  onValueChange={(nextValue) => {
                    if (isLookId(nextValue)) {
                      setLook(nextValue);
                    }
                  }}
                />

                {theme === "glass-light" || theme === "glass-dark" ? (
                  <>
                    <WallpaperPicker />
                    <GlassControls />
                  </>
                ) : null}

                <Select
                  id="settings-density-select"
                  label={intl.formatMessage({
                    id: "settings.densityLabel",
                    defaultMessage: "Layout density",
                  })}
                  options={densityOptions}
                  value={density}
                  onValueChange={(nextValue) => {
                    const nextDensity: UiDensity =
                      nextValue === "compact" ? "compact" : "comfortable";
                    setDensity(nextDensity);
                  }}
                />

                <Select
                  id="settings-language-select"
                  label={intl.formatMessage({
                    id: "settings.languageLabel",
                    defaultMessage: "Language",
                  })}
                  hint={intl.formatMessage({
                    id: "settings.languageHint",
                    defaultMessage: "The page reloads to change language.",
                  })}
                  options={SUPPORTED_LOCALES.map((tag) => ({
                    value: tag,
                    label: LOCALE_NAMES[tag],
                  }))}
                  value={detectLocale()}
                  onValueChange={(nextValue) => {
                    const chosen = SUPPORTED_LOCALES.find((tag) => tag === nextValue);
                    if (chosen !== undefined && chosen !== detectLocale()) {
                      saveLocale(chosen);
                      globalThis.location.reload();
                    }
                  }}
                />

                <Select
                  id="settings-timezone-select"
                  label={intl.formatMessage({
                    id: "settings.timeZoneLabel",
                    defaultMessage: "Explicit time zone",
                  })}
                  hint={intl.formatMessage({
                    id: "settings.timeZoneHint",
                    defaultMessage:
                      "All audit, approval, and session timestamps render with explicit time zone abbreviations.",
                  })}
                  options={timeZoneOptions}
                  value={timeZone}
                  onValueChange={(nextValue) => {
                    setTimeZone(nextValue);
                  }}
                />

                <p data-testid="timezone-preview">
                  <FormattedMessage
                    id="settings.timeZonePreview"
                    defaultMessage="Timestamp preview: {timestamp}"
                    values={{ timestamp: previewTimestamp }}
                  />
                </p>
              </div>
            </Card>

            <AboutCard />
          </>
        ) : null}

        {section === "surfaces" ? (
          <Card
            title={intl.formatMessage({
              id: "settings.policySectionTitle",
              defaultMessage: "Surface capabilities & enterprise policy locks",
            })}
            description={intl.formatMessage({
              id: "settings.policySectionDescription",
              defaultMessage:
                "Server-enforced enterprise policies lock restricted capabilities. Disabling controls in the UI is informational and enforced by the backend.",
            })}
            headerActions={
              <Button
                variant="secondary"
                size="sm"
                disabled={isRefreshingPolicy}
                onClick={() => {
                  void handleRefreshPolicy();
                }}
              >
                <FormattedMessage id="settings.refreshPolicyLock" defaultMessage="Refresh policy" />
              </Button>
            }
          >
            <div className="stack">
              {hasAnyLock ? (
                <Banner
                  variant="info"
                  role="status"
                  title={<FormattedMessage id="policy.lockedByOrg" />}
                >
                  <FormattedMessage
                    id="settings.policyActiveNotice"
                    defaultMessage="One or more surface controls are locked by EnterprisePolicyLock."
                  />
                </Banner>
              ) : null}

              {policyLock === null ? (
                <Banner
                  variant="info"
                  role="status"
                  title={intl.formatMessage({
                    id: "settings.policyUnavailable",
                    defaultMessage: "Policy lock state not loaded yet.",
                  })}
                />
              ) : null}

              {surfaceError !== null ? (
                <Banner variant="danger" role="alert">
                  {surfaceError}
                </Banner>
              ) : null}

              <Switch
                id="policy-toggle-local-pc"
                label={intl.formatMessage({
                  id: "settings.localPcLabel",
                  defaultMessage: "Local PC folders",
                })}
                description={intl.formatMessage({
                  id: "settings.localPcDescription",
                  defaultMessage:
                    "Let bots work in folders on this computer that you share with each one (bot settings, Folders). They ask before every action.",
                })}
                checked={localPcLock ? false : surfaceState.local_pc_enabled}
                disabled={Boolean(localPcLock)}
                {...(localPcLock ? { policyLock: localPcLock } : {})}
                onCheckedChange={(checked) => {
                  if (!localPcLock) {
                    saveSurface("local_pc", "local_pc_enabled", checked);
                  }
                }}
              />

              <Switch
                id="policy-toggle-cloud-stt"
                label={intl.formatMessage({
                  id: "settings.cloudSttLabel",
                  defaultMessage: "Cloud speech-to-text",
                })}
                description={intl.formatMessage({
                  id: "settings.cloudSttDescription",
                  defaultMessage: "Allow cloud voice transcription before inserting drafts.",
                })}
                checked={cloudSttLock ? false : surfaceState.cloud_stt_enabled}
                disabled={Boolean(cloudSttLock)}
                {...(cloudSttLock ? { policyLock: cloudSttLock } : {})}
                onCheckedChange={(checked) => {
                  if (!cloudSttLock) {
                    saveSurface("cloud_stt", "cloud_stt_enabled", checked);
                  }
                }}
              />

              <Switch
                id="policy-toggle-verified-marketplace"
                label={intl.formatMessage({
                  id: "settings.verifiedMarketplaceLabel",
                  defaultMessage: "Require verified marketplace connectors",
                })}
                description={intl.formatMessage({
                  id: "settings.verifiedMarketplaceDescription",
                  defaultMessage:
                    "Block installation of unverified connectors when enforced by enterprise policy.",
                })}
                checked={verifiedMarketplaceLock ? true : surfaceState.require_verified_marketplace}
                disabled={Boolean(verifiedMarketplaceLock)}
                {...(verifiedMarketplaceLock ? { policyLock: verifiedMarketplaceLock } : {})}
                onCheckedChange={(checked) => {
                  if (!verifiedMarketplaceLock) {
                    setSurfaceState((prev) => ({
                      ...prev,
                      require_verified_marketplace: checked,
                    }));
                  }
                }}
              />
            </div>
          </Card>
        ) : null}
      </div>
    </div>
  );
}
