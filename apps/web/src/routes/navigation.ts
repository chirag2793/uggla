import {
  Brain,
  CalendarClock,
  Gauge,
  KeyRound,
  Library,
  MessageCircle,
  Plug,
  ShieldCheck,
  type LucideIcon,
} from "lucide-react";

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

export const OPERATORS = ["owner", "admin", "operator"] as const;
export const ADMINS = ["owner", "admin"] as const;

/** The chat pages, and the live screen that is opened from a chat. */
export const CHAT_PATHS: readonly string[] = ["/", "/chat", "/bots"];

export interface NavItem {
  readonly to: AppRoutePath;
  readonly testId: string;
  readonly messageId: string;
  readonly requiredRoles?: readonly string[];
}

/** Pages that belong together share one place in the rail and are tabs of one page. */
export interface NavSection {
  readonly id: "work" | "library" | "knowledge";
  readonly messageId: string;
  readonly tabs: readonly NavItem[];
}

export const SECTIONS: readonly NavSection[] = [
  {
    id: "work",
    messageId: "nav.work",
    tabs: [
      { to: "/work", testId: "nav-work", messageId: "nav.overview" },
      { to: "/routines", testId: "nav-routines", messageId: "nav.routines" },
    ],
  },
  {
    id: "library",
    messageId: "nav.library",
    tabs: [
      { to: "/files", testId: "nav-files", messageId: "nav.files" },
      { to: "/pages", testId: "nav-pages", messageId: "nav.pages" },
    ],
  },
  {
    id: "knowledge",
    messageId: "nav.knowledge",
    tabs: [
      { to: "/memory", testId: "nav-memory", messageId: "nav.memory" },
      { to: "/skills", testId: "nav-skills", messageId: "nav.skills" },
    ],
  },
];

export function sectionOf(path: string): NavSection | undefined {
  return SECTIONS.find((section) => section.tabs.some((tab) => tab.to === path));
}

export interface RailItem extends NavItem {
  readonly icon: LucideIcon;
  /** Every page this item stands for. */
  readonly pages: readonly string[];
}

const sectionPages = (id: NavSection["id"]): readonly string[] =>
  SECTIONS.find((section) => section.id === id)?.tabs.map((tab) => tab.to) ?? [];

export const RAIL_ITEMS: readonly RailItem[] = [
  {
    to: "/chat",
    testId: "nav-chat",
    messageId: "nav.chat",
    icon: MessageCircle,
    pages: [...CHAT_PATHS, "/liveview"],
  },
  {
    to: "/approvals",
    testId: "nav-approvals",
    messageId: "nav.approvals",
    icon: ShieldCheck,
    requiredRoles: OPERATORS,
    pages: ["/approvals"],
  },
  {
    to: "/work",
    testId: "rail-work",
    messageId: "nav.work",
    icon: CalendarClock,
    pages: sectionPages("work"),
  },
  {
    to: "/files",
    testId: "rail-library",
    messageId: "nav.library",
    icon: Library,
    pages: sectionPages("library"),
  },
  {
    to: "/memory",
    testId: "rail-knowledge",
    messageId: "nav.knowledge",
    icon: Brain,
    pages: sectionPages("knowledge"),
  },
];

/** Pages of their own that are listed beside the sections of Settings. */
export interface SettingsPage extends NavItem {
  readonly icon: LucideIcon;
  /** Listed only with Advanced tools on, or while it is open. */
  readonly advanced?: boolean;
}

export const SETTINGS_PAGES: readonly SettingsPage[] = [
  {
    to: "/connectors",
    testId: "nav-connectors",
    messageId: "nav.connectors",
    icon: Plug,
    requiredRoles: ADMINS,
  },
  { to: "/usage", testId: "nav-usage", messageId: "nav.usage", icon: Gauge, advanced: true },
  {
    to: "/vault",
    testId: "nav-vault",
    messageId: "nav.vault",
    icon: KeyRound,
    requiredRoles: ADMINS,
    advanced: true,
  },
];

export const SETTINGS_PATHS: readonly string[] = [
  "/settings",
  ...SETTINGS_PAGES.map((page) => page.to),
];
