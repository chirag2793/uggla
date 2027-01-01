import * as React from "react";
import { useIntl } from "react-intl";
import type {
  ActiveHarness,
  BotGroup,
  BotRecord,
  ModelsView,
  SessionRecord,
} from "../../api/types";
import type { BotLook } from "../../avatars/botLook";
import { formatExplicitTimestamp } from "../../i18n";
import { MODELS_CHANGED_EVENT } from "../../state/modelsChanged";
import { startVisibleInterval } from "../../state/polling";
import { useUgglaApp } from "../../state/sessionStore";
import { BotDialogs } from "./BotDialogs";
import type { BotTemplate } from "./botTemplates";

/** What the provider reported when the page loaded; empty when it could not list models. */
export const NO_MODELS: ModelsView = {
  provider: "",
  models: [],
  default_model: null,
  detected: false,
};

/** The bot's own model, else the provider's default, else nothing (the person picks one). */
export function getBotModel(bot: BotRecord | null, fallback = ""): string {
  const raw = bot?.config["model"];
  return typeof raw === "string" && raw.trim().length > 0 ? raw.trim() : fallback;
}

export type BotDialog = "create" | "configure" | "delete" | null;

export interface Workspace {
  readonly bots: readonly BotRecord[];
  /** Models detected from the provider, and the default for a bot that has none set. */
  readonly models: ModelsView;
  /** The model a bot will use: its own, else the provider's default. */
  readonly modelOf: (bot: BotRecord | null) => string;
  /** The harness (such as Antigravity) answering chat in place of the model, if one is chosen. */
  readonly harness: ActiveHarness | null;
  readonly sessions: readonly SessionRecord[];
  /** Bots that work together in one conversation. */
  readonly groups: readonly BotGroup[];
  /** The group whose conversation is open, if it is one. */
  readonly openGroup: BotGroup | null;
  readonly makeGroup: (name: string, memberIds: readonly string[]) => Promise<boolean>;
  readonly removeGroup: (group: BotGroup) => Promise<void>;
  readonly selectedBot: BotRecord | null;
  readonly selectedSession: SessionRecord | null;
  readonly loading: boolean;
  readonly errorMessage: string | null;
  readonly auditFeedback: string | null;
  readonly dialog: BotDialog;
  readonly setDialog: (dialog: BotDialog) => void;
  /** The template the create-bot form starts from, if one was chosen first. */
  readonly template: BotTemplate | null;
  /** Opens the create-bot form with a template filled in. */
  readonly startFromTemplate: (template: BotTemplate) => void;
  readonly setError: (message: string | null) => void;
  readonly selectBot: (botId: string) => void;
  readonly selectSession: (session: SessionRecord) => void;
  /** Shows a conversation the server just made (a branch or a hand-over) and opens it. */
  readonly adoptSession: (session: SessionRecord) => void;
  /** Leaves the open conversation, so the next message starts a new one. */
  readonly startNewChat: () => void;
  readonly createSession: (title?: string) => Promise<SessionRecord | null>;
  readonly createBot: (name: string, model: string, prompt: string, look: BotLook) => Promise<void>;
  readonly updateBot: (name: string, model: string, prompt: string, look: BotLook) => Promise<void>;
  readonly deleteBot: () => Promise<void>;
  /** Deletes one conversation. Resolves to whether the server deleted it. */
  readonly removeSession: (session: SessionRecord) => Promise<boolean>;
}

const WorkspaceContext = React.createContext<Workspace | null>(null);

export function useWorkspace(): Workspace {
  const value = React.useContext(WorkspaceContext);
  if (!value) {
    throw new Error("useWorkspace requires WorkspaceProvider");
  }
  return value;
}

function jsonEquals<T>(a: T, b: T): boolean {
  return JSON.stringify(a) === JSON.stringify(b);
}

function messageOf(err: unknown, fallback: string): string {
  return err instanceof Error ? err.message : fallback;
}

export interface WorkspaceProviderProps {
  readonly children: React.ReactNode;
  readonly initialBotId?: string;
  readonly initialSessionId?: string;
}

/** Every bot's chats, the newest first. The server lists a bot's oldest chat first. */
function newestFirst(perBot: readonly unknown[]): readonly SessionRecord[] {
  return perBot
    .flatMap((s) => (Array.isArray(s) ? (s as SessionRecord[]) : []))
    .sort((a, b) => Date.parse(b.created_at) - Date.parse(a.created_at));
}

export function WorkspaceProvider({
  children,
  initialBotId,
  initialSessionId,
}: WorkspaceProviderProps): React.ReactElement {
  const intl = useIntl();
  const { api, session, timeZone, pushNotification } = useUgglaApp();
  const signedIn = Boolean(session?.authenticated);

  const [bots, setBots] = React.useState<readonly BotRecord[]>([]);
  const [models, setModels] = React.useState<ModelsView>(NO_MODELS);
  const [harness, setHarness] = React.useState<ActiveHarness | null>(null);
  const [sessions, setSessions] = React.useState<readonly SessionRecord[]>([]);
  const [groups, setGroups] = React.useState<readonly BotGroup[]>([]);
  const [botId, setBotId] = React.useState<string | null>(initialBotId ?? null);
  const [sessionId, setSessionId] = React.useState<string | null>(initialSessionId ?? null);
  const [loading, setLoading] = React.useState(true);
  const [errorMessage, setError] = React.useState<string | null>(null);
  const [auditFeedback, setAudit] = React.useState<string | null>(null);
  const [dialog, setDialog] = React.useState<BotDialog>(null);
  const [template, setTemplate] = React.useState<BotTemplate | null>(null);
  // A template only applies to the form it opened.
  React.useEffect(() => {
    if (dialog !== "create") {
      setTemplate(null);
    }
  }, [dialog]);
  // A notice is a toast: it goes away by itself.
  React.useEffect(() => {
    if (auditFeedback === null) {
      return;
    }
    const timer = window.setTimeout(() => {
      setAudit(null);
    }, 6_000);
    return () => {
      window.clearTimeout(timer);
    };
  }, [auditFeedback]);

  React.useEffect(() => {
    if (!signedIn) {
      setBots([]);
      setSessions([]);
      setGroups([]);
      return;
    }
    let cancelled = false;
    const load = async (): Promise<void> => {
      setLoading(true);
      try {
        const list: unknown = await api.listBots();
        const nextBots = Array.isArray(list) ? (list as BotRecord[]) : [];
        const perBot = await Promise.all(nextBots.map((b) => api.listBotSessions(b.id)));
        const foundGroups = await api.listGroups().catch(() => [] as BotGroup[]);
        if (cancelled) {
          return;
        }
        const all = newestFirst(perBot);
        setGroups(Array.isArray(foundGroups) ? foundGroups : []);
        const first = nextBots.find((b) => b.id === initialBotId) ?? nextBots[0];
        const open =
          all.find((s) => s.id === initialSessionId) ?? all.find((s) => s.bot_id === first?.id);
        setBots(nextBots);
        setSessions(all);
        setBotId(open?.bot_id ?? first?.id ?? null);
        setSessionId(open?.id ?? null);
      } catch (err: unknown) {
        if (!cancelled) {
          setError(messageOf(err, "Failed to load bots"));
        }
      } finally {
        if (!cancelled) {
          setLoading(false);
        }
      }
    };
    void load();
    return () => {
      cancelled = true;
    };
  }, [api, initialBotId, initialSessionId, signedIn]);

  // Ask the provider which models this key can use, so the picker lists them.
  React.useEffect(() => {
    if (!signedIn) {
      return;
    }
    let cancelled = false;
    const load = (): void => {
      api
        .listModels()
        .then((found) => {
          if (!cancelled && Array.isArray(found.models)) {
            setModels(found);
          }
        })
        .catch(() => {
          // Without a list the picker falls back to typing a model id.
        });
      api
        .getActiveHarness()
        .then((found) => {
          if (!cancelled) {
            setHarness(found.active_id ? found : null);
          }
        })
        .catch(() => {
          // An older server has no harnesses: the model answers, as before.
        });
    };
    load();
    // A provider chosen or detected again in Settings: ask for the new list.
    window.addEventListener(MODELS_CHANGED_EVENT, load);
    return () => {
      cancelled = true;
      window.removeEventListener(MODELS_CHANGED_EVENT, load);
    };
  }, [api, signedIn]);

  // Bots can also be created (or removed) by another bot while a chat is open. Re-read the
  // lists periodically and on focus; selection is left alone.
  React.useEffect(() => {
    if (!signedIn) {
      return;
    }
    let cancelled = false;
    const refresh = async (): Promise<boolean> => {
      try {
        const list: unknown = await api.listBots();
        const nextBots = Array.isArray(list) ? (list as BotRecord[]) : [];
        const perBot = await Promise.all(nextBots.map((b) => api.listBotSessions(b.id)));
        const foundGroups = await api.listGroups().catch(() => [] as BotGroup[]);
        if (cancelled) {
          return true;
        }
        const nextSessions = newestFirst(perBot);
        const nextGroups = Array.isArray(foundGroups) ? foundGroups : [];
        setBots((prev) => (jsonEquals(prev, nextBots) ? prev : nextBots));
        setSessions((prev) => (jsonEquals(prev, nextSessions) ? prev : nextSessions));
        setGroups((prev) => (jsonEquals(prev, nextGroups) ? prev : nextGroups));
        return true;
      } catch {
        // Keep what is shown; the next tick tries again, later each time it fails.
        return false;
      }
    };
    const stopPolling = startVisibleInterval(refresh, 8000, true);
    const onFocus = (): void => void refresh();
    window.addEventListener("focus", onFocus);
    return () => {
      cancelled = true;
      stopPolling();
      window.removeEventListener("focus", onFocus);
    };
  }, [api, signedIn]);

  const selectedBot = bots.find((b) => b.id === botId) ?? null;
  const selectedSession = sessions.find((s) => s.id === sessionId) ?? null;
  const openGroup = groups.find((g) => g.session_id === sessionId) ?? null;

  const audit = React.useCallback(
    (id: string, defaultMessage: string, values: Record<string, string>): void => {
      setAudit(intl.formatMessage({ id, defaultMessage }, values));
    },
    [intl],
  );

  const value: Workspace = React.useMemo(
    () => ({
      bots,
      models,
      modelOf: (bot) => getBotModel(bot, models.default_model ?? ""),
      harness,
      sessions,
      groups,
      openGroup,
      makeGroup: async (name, memberIds) => {
        setError(null);
        try {
          const created = await api.createGroup({ name, members: memberIds });
          setGroups((prev) => [created, ...prev]);
          const chat = (await api.listBotSessions(created.lead)).find(
            (s) => s.id === created.session_id,
          );
          if (chat) {
            setSessions((prev) => [chat, ...prev.filter((s) => s.id !== chat.id)]);
          }
          setBotId(created.lead);
          setSessionId(created.session_id);
          return true;
        } catch (err: unknown) {
          setError(messageOf(err, "Failed to create group"));
          return false;
        }
      },
      removeGroup: async (group) => {
        setError(null);
        try {
          await api.deleteGroup(group.id);
          setGroups((prev) => prev.filter((g) => g.id !== group.id));
        } catch (err: unknown) {
          setError(messageOf(err, "Failed to delete group"));
        }
      },
      selectedBot,
      selectedSession,
      loading,
      errorMessage,
      auditFeedback,
      dialog,
      setDialog,
      template,
      startFromTemplate: (next) => {
        setTemplate(next);
        setDialog("create");
      },
      setError,
      selectBot: (id) => {
        setBotId(id);
        setSessionId(sessions.find((s) => s.bot_id === id)?.id ?? null);
      },
      selectSession: (next) => {
        setBotId(next.bot_id);
        setSessionId(next.id);
      },
      adoptSession: (next) => {
        setSessions((prev) => [next, ...prev.filter((s) => s.id !== next.id)]);
        setBotId(next.bot_id);
        setSessionId(next.id);
      },
      startNewChat: () => {
        setSessionId(null);
      },
      createSession: async (title) => {
        if (!botId) {
          return null;
        }
        setError(null);
        try {
          const created = await api.createBotSession(botId, title ? { title } : {});
          setSessions((prev) => [created, ...prev]);
          setSessionId(created.id);
          return created;
        } catch (err: unknown) {
          setError(messageOf(err, "Failed to create session"));
          return null;
        }
      },
      createBot: async (name, model, prompt, look) => {
        setError(null);
        try {
          const created = await api.createBot({
            name,
            model: model || null,
            config: { avatar: look, ...(prompt ? { system_prompt: prompt } : {}) },
          });
          setBots((prev) => [...prev, created]);
          setBotId(created.id);
          setSessionId(null);
          setDialog(null);
          audit("bots.createdAudit", "Created bot {name} at {timestamp}.", {
            name: created.name,
            timestamp: formatExplicitTimestamp(created.created_at, timeZone),
          });
        } catch (err: unknown) {
          setError(messageOf(err, "Failed to create bot"));
        }
      },
      updateBot: async (name, model, prompt, look) => {
        if (!selectedBot) {
          return;
        }
        setError(null);
        const config: Record<string, unknown> = { ...selectedBot.config, avatar: look };
        if (model) {
          config["model"] = model;
        }
        if (prompt) {
          config["system_prompt"] = prompt;
        } else {
          delete config["system_prompt"];
        }
        try {
          const updated = await api.updateBot(selectedBot.id, {
            name,
            state: selectedBot.state,
            config,
          });
          setBots((prev) => prev.map((b) => (b.id === updated.id ? updated : b)));
          setDialog(null);
          // Say plainly that the change stuck, and which model the next reply uses.
          pushNotification({
            title: intl.formatMessage({ id: "bots.savedTitle", defaultMessage: "Saved" }),
            detail: intl.formatMessage(
              {
                id: "bots.savedModel",
                defaultMessage: "{name} will use {model} from its next reply.",
              },
              { name: updated.name, model: getBotModel(updated, models.default_model ?? "") },
            ),
            severity: "info",
          });
          audit("bots.updatedAudit", "Updated bot {name} at {timestamp}.", {
            name: updated.name,
            timestamp: formatExplicitTimestamp(updated.updated_at, timeZone),
          });
        } catch (err: unknown) {
          setError(messageOf(err, "Failed to update bot"));
        }
      },
      removeSession: async (target) => {
        setError(null);
        try {
          await api.deleteSession(target.id);
        } catch (err: unknown) {
          setError(messageOf(err, "Failed to delete chat"));
          return false;
        }
        setSessions((prev) => prev.filter((s) => s.id !== target.id));
        if (sessionId === target.id) {
          setSessionId(
            sessions.find((s) => s.bot_id === target.bot_id && s.id !== target.id)?.id ?? null,
          );
        }
        return true;
      },
      deleteBot: async () => {
        if (!selectedBot) {
          return;
        }
        const target = selectedBot;
        setError(null);
        try {
          await api.deleteBot(target.id);
          const remaining = bots.filter((b) => b.id !== target.id);
          const nextId = remaining[0]?.id ?? null;
          setBots(remaining);
          setSessions((prev) => prev.filter((s) => s.bot_id !== target.id));
          setBotId(nextId);
          setSessionId(sessions.find((s) => s.bot_id === nextId)?.id ?? null);
          setDialog(null);
          audit("bots.deletedAudit", "Deleted/archived bot {name} ({id}) at {timestamp}.", {
            name: target.name,
            id: target.id,
            timestamp: formatExplicitTimestamp(new Date(), timeZone),
          });
        } catch (err: unknown) {
          setError(messageOf(err, "Failed to delete bot"));
        }
      },
    }),
    [
      api,
      audit,
      auditFeedback,
      botId,
      bots,
      dialog,
      errorMessage,
      groups,
      intl,
      loading,
      models,
      harness,
      openGroup,
      pushNotification,
      selectedBot,
      selectedSession,
      sessionId,
      sessions,
      template,
      timeZone,
    ],
  );

  return (
    <WorkspaceContext.Provider value={value}>
      {children}
      <BotDialogs />
    </WorkspaceContext.Provider>
  );
}
