import type * as React from "react";
import { createElement, Fragment } from "react";
import { describe, expect, it } from "vitest";
import { render, screen } from "@testing-library/react";
import { createIntl, createIntlCache, FormattedMessage } from "react-intl";
import enMessages from "./en.json";
import {
  AppIntlProvider,
  DEFAULT_TIMEZONE,
  detectLocale,
  formatExplicitTimestamp,
  formatShortAge,
  MESSAGES,
  resolveLocale,
  resolveTimeZone,
  saveLocale,
  SUPPORTED_LOCALES,
} from "./index.tsx";

const REQUIRED_DOMAIN_PREFIXES = [
  "nav.",
  "auth.",
  "bots.",
  "chat.",
  "liveview.",
  "approvals.",
  "routines.",
  "usage.",
  "vault.",
  "connectors.",
  "policy.",
  "error.",
] as const;

const SAMPLE_ICU_VALUES: Readonly<
  Record<string, string | number | ((chunks: React.ReactNode[]) => React.ReactNode)>
> = {
  link: (chunks) => chunks,
  strong: (chunks) => chunks,
  waitingOn: "Finance",
  day: 1,
  id: "run-1",
  weekday: "Monday",
  status: "waiting",
  title: "Follow up",
  chats: "Q4 report",
  toolCalls: 9,
  failed: 1,
  succeeded: 2,
  runs: 3,
  deviceId: "dev-01",
  addr: "127.0.0.1:8081",
  env: "ANTHROPIC_API_KEY",
  skill: "weekly-report",
  version: "0.1.0",
  actionLabel: "manage vault secrets",
  requiredRoles: "owner, admin",
  organization: "Acme Corp",
  role: "admin",
  count: 2,
  length: 7,
  max: 12,
  n: 2,
  policyName: "Acme policy",
  stepNo: 3,
  runId: "run-1",
  bot: "Researcher",
  cost: "€1.20",
  minutes: 5,
  grantId: "grant-1",
  botLabel: "Researcher",
  publisher: "Acme",
  visibility: "public",
  createdAt: "Dec 07, 2026, 10:00:00 UTC",
  tools: "read, search",
  holderSubject: "alice@acme.test",
  remainingSeconds: 30,
  sandboxId: "sbx-1",
  transport: "websocket",
  hint: "sk-…1234",
  provider: "Anthropic",
  when: "Dec 07, 2026",
  where: "this server",
  slug: "weekly",
  path: "reports/q3.md",
  period: "monthly",
  origin: "https://example.com",
  keyId: "key-1",
  botName: "Researcher",
  connectorId: "github",
  name: "GitHub",
  fileName: "notes.txt",
  site: "example.com",
  time: "10:30",
  input: "1,200",
  output: "450",
  sites: "example.com",
  attempt: 3,
  code: "ABCD-1234",
  facts: 2,
  number: 1,
  names: "Watch mail",
  service: "Telegram",
  account: "uggla_bot",
  removed: 1,
  added: 1,
  tool: "github__create_issue",
  timestamp: "Dec 07, 2026, 10:00:00 UTC",
  controller: "alice@acme.test",
  expiresAt: "Dec 07, 2026, 10:15:00 UTC",
  actor: "bob@acme.test",
  level: "high",
  used: "12,400",
  limit: "100,000",
  amount: "$4.20",
  start: "Dec 01, 2026",
  end: "Dec 31, 2026",
  rank: 1,
  model: "claude-sonnet",
  percent: 85,
  handle: "vault:prod-db-readonly",
  scope: "read:issues",
  targets: "slack, email",
  field: "SMTP host",
  reason: "Disabled by workspace security baseline",
  policyId: "pol-001",
  retryAfterSeconds: 30,
  auditRef: "aud_9f8e7d",
  timeZone: "UTC",
  locale: "en",
  app: "github",
  description: "every weekday at 9am",
  lead: "Researcher",
};

function hasBalancedBraces(template: string): boolean {
  let depth = 0;
  let inSingleQuote = false;
  for (let i = 0; i < template.length; i += 1) {
    const ch = template[i];
    if (ch === "'") {
      if (template[i + 1] === "'") {
        i += 1;
        continue;
      }
      inSingleQuote = !inSingleQuote;
      continue;
    }
    if (inSingleQuote) {
      continue;
    }
    if (ch === "{") {
      depth += 1;
    } else if (ch === "}") {
      depth -= 1;
      if (depth < 0) {
        return false;
      }
    }
  }
  return depth === 0;
}

/** The {placeholders} and <tags> a message uses, so translations can be held to the same set. */
function placeholdersOf(message: string): string[] {
  const names = new Set<string>();
  for (const match of message.matchAll(/\{\s*(\w+)\s*[,}]/g)) {
    names.add(match[1] ?? "");
  }
  for (const match of message.matchAll(/<(\w+)>/g)) {
    names.add(`<${match[1] ?? ""}>`);
  }
  return [...names].sort();
}

describe("every language has the same messages as English", () => {
  it.each(Object.entries(MESSAGES).filter(([tag]) => tag !== "en"))(
    "%s has the same keys and placeholders as en",
    (_tag, catalog) => {
      const missing = Object.keys(enMessages).filter((key) => !(key in catalog));
      const extra = Object.keys(catalog).filter((key) => !(key in enMessages));
      const changed = Object.entries(catalog)
        .filter(
          ([key, text]) =>
            key in enMessages &&
            placeholdersOf(text).join() !==
              placeholdersOf((enMessages as Record<string, string>)[key] ?? "").join(),
        )
        .map(([key]) => key);
      expect({ missing, extra, changed }).toEqual({ missing: [], extra: [], changed: [] });
    },
  );

  it("shows the person's saved language, then the browser's, then English", () => {
    globalThis.localStorage.clear();
    expect(detectLocale()).toBe("en");
    saveLocale("en");
    expect(globalThis.localStorage.getItem("uggla.locale")).toBe("en");
    globalThis.localStorage.setItem("uggla.locale", "xx");
    expect(detectLocale()).toBe("en");
    saveLocale("de");
    expect(detectLocale()).toBe("de");
    globalThis.localStorage.clear();
  });

  it("shows German text, with its placeholders filled, when the language is German", () => {
    render(
      createElement(AppIntlProvider, {
        locale: "de",
        children: createElement(
          Fragment,
          null,
          createElement("span", null, createElement(FormattedMessage, { id: "nav.settings" })),
          createElement(
            "span",
            null,
            createElement(FormattedMessage, { id: "chat.conversationCount", values: { count: 3 } }),
          ),
        ),
      }),
    );
    expect(screen.getByText("Einstellungen")).toBeTruthy();
    expect(screen.getByText("3 Unterhaltungen")).toBeTruthy();
  });

  it("finds placeholders and tags in a message", () => {
    expect(
      placeholdersOf("Hi {name}, <link>go</link> {count, plural, one {# item} other {# items}}"),
    ).toEqual(["<link>", "count", "name"]);
  });
});

describe("i18n catalog and ICU validation", () => {
  it("exposes supported locales and UTC default timezone", () => {
    expect(SUPPORTED_LOCALES).toEqual(["en", "de"]);
    expect(DEFAULT_TIMEZONE).toBe("UTC");
    expect(resolveLocale("en-US")).toBe("en");
    expect(resolveLocale("fr")).toBe("en");
    expect(resolveLocale("de-AT")).toBe("de");
    expect(resolveTimeZone("Invalid/Zone")).toBe("UTC");
    expect(resolveTimeZone("America/New_York")).toBe("America/New_York");
  });

  it("covers all required application domains in en.json", () => {
    const keys = Object.keys(enMessages);
    for (const prefix of REQUIRED_DOMAIN_PREFIXES) {
      const matching = keys.filter((k) => k.startsWith(prefix));
      expect(matching.length, `Expected keys for domain ${prefix}`).toBeGreaterThan(0);
    }
  });

  it.each(SUPPORTED_LOCALES)(
    "has valid, non-empty ICU message strings in %s with zero malformed or missing placeholders",
    (locale) => {
      const errors: Error[] = [];
      const intl = createIntl(
        {
          locale,
          defaultLocale: "en",
          messages: MESSAGES[locale],
          onError: (err) => {
            errors.push(err);
          },
        },
        createIntlCache(),
      );

      for (const [id, message] of Object.entries(MESSAGES[locale])) {
        expect(message.trim().length, `Empty message for key ${id}`).toBeGreaterThan(0);
        // An empty branch of a select or plural (`none {}`) is fine; an empty placeholder is not.
        expect(message.replace(/\b\w+\s*\{\}/g, ""), `Empty placeholder {} in ${id}`).not.toContain(
          "{}",
        );
        expect(hasBalancedBraces(message), `Unbalanced braces in ${id}`).toBe(true);

        const formatted = intl.formatMessage({ id }, SAMPLE_ICU_VALUES);
        expect(formatted.length, `Formatted output empty for ${id}`).toBeGreaterThan(0);
      }

      expect(errors).toEqual([]);
    },
  );
});

describe("formatShortAge", () => {
  const now = Date.parse("2026-12-10T12:00:00Z");
  it.each([
    ["2026-12-10T11:59:50Z", "1m"],
    ["2026-12-10T11:15:00Z", "45m"],
    ["2026-12-10T09:00:00Z", "3h"],
    ["2026-12-07T12:00:00Z", "Mon"],
    ["2026-11-02T12:00:00Z", "Nov 2"],
    // A clock that is a little ahead must not show a negative age.
    ["2026-12-10T12:00:30Z", "1m"],
  ])("shortens %s to %s", (iso, text) => {
    expect(formatShortAge(iso, "en", "UTC", now)).toBe(text);
  });

  it("shows nothing for a missing or broken time", () => {
    expect(formatShortAge(undefined, "en", "UTC", now)).toBeNull();
    expect(formatShortAge("soon", "en", "UTC", now)).toBeNull();
  });
});

describe("formatExplicitTimestamp", () => {
  it("formats timestamps with explicit UTC timezone by default", () => {
    const formatted = formatExplicitTimestamp("2026-12-07T10:23:56Z");
    expect(formatted).toContain("UTC");
    expect(formatted).toContain("2026");
    expect(formatted).toContain("10:23:56");
  });

  it("formats timestamps with requested explicit IANA time zones", () => {
    const ny = formatExplicitTimestamp("2026-12-07T10:23:56Z", "America/New_York", "en");
    expect(ny).toMatch(/\b(EST|GMT-5)\b/);
    expect(ny).toContain("05:23:56");

    const tokyo = formatExplicitTimestamp("2026-12-07T10:23:56Z", "Asia/Tokyo", "en");
    expect(tokyo).toMatch(/\b(JST|GMT\+9)\b/);
    expect(tokyo).toContain("19:23:56");
  });

  it("falls back to UTC for invalid time zones and throws on invalid timestamps", () => {
    const fallback = formatExplicitTimestamp("2026-12-07T10:23:56Z", "Not/A_Zone", "en");
    expect(fallback).toContain("UTC");

    expect(() => formatExplicitTimestamp("not-a-date", "UTC", "en")).toThrow(RangeError);
  });
});

describe("AppIntlProvider", () => {
  it("provides ICU message formatting via react-intl", () => {
    render(
      createElement(AppIntlProvider, {
        locale: "en",
        timeZone: "UTC",
        children: createElement(FormattedMessage, {
          id: "approvals.pendingCount",
          values: { count: 1 },
        }),
      }),
    );

    expect(screen.getByText("1 pending approval")).toBeInTheDocument();
  });
});
