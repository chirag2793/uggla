import type { ReactElement, ReactNode } from "react";
import { IntlProvider } from "react-intl";
import deMessages from "./de.json" with { type: "json" };
import enMessages from "./en.json" with { type: "json" };

export const SUPPORTED_LOCALES = ["en", "de"] as const;
export type SupportedLocale = (typeof SUPPORTED_LOCALES)[number];

export const DEFAULT_LOCALE: SupportedLocale = "en";
export const DEFAULT_TIMEZONE = "UTC";

export type TranslationKey = keyof typeof enMessages;
export type MessageCatalog = Readonly<Record<string, string>>;

export const MESSAGES: Readonly<Record<SupportedLocale, MessageCatalog>> = {
  en: enMessages,
  de: deMessages,
};

/** Each language in its own name, so a person can find theirs whatever language is showing. */
export const LOCALE_NAMES: Readonly<Record<SupportedLocale, string>> = {
  en: "English",
  de: "Deutsch",
};

/**
 * Resolves a requested locale tag to a supported locale, falling back to DEFAULT_LOCALE.
 */
export function resolveLocale(input?: string | null): SupportedLocale {
  if (input === undefined || input === null || input.trim().length === 0) {
    return DEFAULT_LOCALE;
  }
  const normalized = input.trim().toLowerCase();
  for (const supported of SUPPORTED_LOCALES) {
    if (normalized === supported || normalized.startsWith(`${supported}-`)) {
      return supported;
    }
  }
  return DEFAULT_LOCALE;
}

const LOCALE_STORAGE_KEY = "uggla.locale";

/**
 * The language to show: the one the person chose, else the browser's, else English. A language
 * the app has no catalog for is never returned.
 */
export function detectLocale(): SupportedLocale {
  try {
    const stored = globalThis.localStorage.getItem(LOCALE_STORAGE_KEY);
    if (stored !== null && (SUPPORTED_LOCALES as readonly string[]).includes(stored)) {
      return stored as SupportedLocale;
    }
  } catch {
    // Storage may be blocked; the browser's language still applies.
  }
  const preferred = typeof navigator === "undefined" ? [] : [...navigator.languages];
  for (const tag of preferred) {
    const lower = tag.trim().toLowerCase();
    const match = (SUPPORTED_LOCALES as readonly string[]).find(
      (supported) => lower === supported || lower.startsWith(`${supported}-`),
    );
    if (match !== undefined) {
      return match as SupportedLocale;
    }
  }
  return DEFAULT_LOCALE;
}

/** Remembers the person's choice of language for next time. */
export function saveLocale(locale: SupportedLocale): void {
  try {
    globalThis.localStorage.setItem(LOCALE_STORAGE_KEY, locale);
  } catch {
    // The choice applies until the page is reloaded.
  }
}

/**
 * Checks whether an IANA time zone identifier is recognized by Intl.DateTimeFormat.
 */
export function isValidTimeZone(timeZone: string): boolean {
  if (timeZone.trim().length === 0) {
    return false;
  }
  try {
    new Intl.DateTimeFormat("en", { timeZone });
    return true;
  } catch {
    return false;
  }
}

/**
 * Resolves an explicit time zone or falls back to DEFAULT_TIMEZONE ("UTC").
 */
export function resolveTimeZone(timeZone?: string | null): string {
  if (timeZone === undefined || timeZone === null) {
    return DEFAULT_TIMEZONE;
  }
  const trimmed = timeZone.trim();
  return isValidTimeZone(trimmed) ? trimmed : DEFAULT_TIMEZONE;
}

/**
 * Returns the host browser's IANA time zone when valid, otherwise DEFAULT_TIMEZONE ("UTC").
 */
export function getBrowserTimeZone(): string {
  try {
    const resolved = Intl.DateTimeFormat().resolvedOptions().timeZone;
    return resolveTimeZone(resolved);
  } catch {
    return DEFAULT_TIMEZONE;
  }
}

/**
 * Formats an ISO timestamp, epoch ms, or Date with an explicit time zone
 * (always including `timeZoneName: "short"`).
 */
export function formatExplicitTimestamp(
  iso: string | number | Date,
  timeZone: string = DEFAULT_TIMEZONE,
  locale: string = DEFAULT_LOCALE,
): string {
  const date = iso instanceof Date ? iso : new Date(iso);
  if (Number.isNaN(date.getTime())) {
    throw new RangeError(`Invalid timestamp provided to formatExplicitTimestamp: ${String(iso)}`);
  }

  const resolvedLocale = resolveLocale(locale);
  const resolvedTimeZone = resolveTimeZone(timeZone);

  return new Intl.DateTimeFormat(resolvedLocale, {
    year: "numeric",
    month: "short",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
    hour12: false,
    timeZone: resolvedTimeZone,
    timeZoneName: "short",
  }).format(date);
}

/**
 * How long ago something was, in as few characters as a list row has room for: "5m", "3h",
 * the weekday within a week, then the date. Null when there is no usable timestamp.
 */
export function formatShortAge(
  iso: string | null | undefined,
  locale: string = DEFAULT_LOCALE,
  timeZone: string = DEFAULT_TIMEZONE,
  now: number = Date.now(),
): string | null {
  const at = new Date(iso ?? "");
  if (Number.isNaN(at.getTime())) {
    return null;
  }
  const resolvedLocale = resolveLocale(locale);
  const minutes = Math.max(0, Math.floor((now - at.getTime()) / 60_000));
  const unit = (value: number, name: "minute" | "hour"): string =>
    new Intl.NumberFormat(resolvedLocale, {
      style: "unit",
      unit: name,
      unitDisplay: "narrow",
    }).format(value);
  if (minutes < 60) {
    return unit(Math.max(1, minutes), "minute");
  }
  if (minutes < 24 * 60) {
    return unit(Math.floor(minutes / 60), "hour");
  }
  const zone = resolveTimeZone(timeZone);
  return minutes < 7 * 24 * 60
    ? new Intl.DateTimeFormat(resolvedLocale, { weekday: "short", timeZone: zone }).format(at)
    : new Intl.DateTimeFormat(resolvedLocale, {
        month: "short",
        day: "numeric",
        timeZone: zone,
      }).format(at);
}

export interface AppIntlProviderProps {
  readonly locale?: string;
  readonly timeZone?: string;
  readonly children: ReactNode;
}

/**
 * Application IntlProvider configured with ICU message formatting,
 * supported locale resolution, and explicit time zone defaults.
 */
export function AppIntlProvider({
  locale = DEFAULT_LOCALE,
  timeZone = DEFAULT_TIMEZONE,
  children,
}: AppIntlProviderProps): ReactElement {
  const resolvedLocale = resolveLocale(locale);
  const resolvedTimeZone = resolveTimeZone(timeZone);

  return (
    <IntlProvider
      locale={resolvedLocale}
      defaultLocale={DEFAULT_LOCALE}
      timeZone={resolvedTimeZone}
      messages={MESSAGES[resolvedLocale]}
    >
      {children}
    </IntlProvider>
  );
}
