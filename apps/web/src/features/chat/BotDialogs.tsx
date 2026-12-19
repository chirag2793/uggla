import * as React from "react";
import { useQuery } from "@tanstack/react-query";
import { FormattedMessage, useIntl } from "react-intl";

const LazyArtifactsView = React.lazy(() =>
  import("../artifacts/ArtifactsView").then((m) => ({ default: m.ArtifactsView })),
);
const LazyMemoryView = React.lazy(() =>
  import("../memory/MemoryView").then((m) => ({ default: m.MemoryView })),
);
const LazySkillsView = React.lazy(() =>
  import("../skills/SkillsView").then((m) => ({ default: m.SkillsView })),
);
import {
  GlassDialog,
  GlassDialogContent,
  GlassDialogTitle,
} from "@/components/glassyui/glass-dialog";
import { lookOf, type BotLook } from "../../avatars/botLook";
import {
  AppLink,
  Button,
  ConfirmDialog,
  Input,
  Select,
  Tabs,
  TabsContent,
  TabsList,
  TabsTrigger,
  Textarea,
} from "../../components/ui";
import { formatExplicitTimestamp } from "../../i18n";
import { useUgglaApp } from "../../state/sessionStore";
import { AvatarPicker } from "./AvatarPicker";
import { BotAvatar } from "./BotAvatar";
import { FoldersTab } from "./FoldersTab";
import { CoworkerTab } from "../coworker/CoworkerTab";
import { botTemplates } from "./botTemplates";
import { getBotModel, useWorkspace } from "./workspace";

const NAME_LIMIT = 32;
const OTHER_MODEL = "__other__";

function BotForm({ mode }: { readonly mode: "create" | "configure" }): React.ReactElement {
  const intl = useIntl();
  const { selectedBot, createBot, updateBot, setDialog, errorMessage, models, template } =
    useWorkspace();
  const editing = mode === "configure" ? selectedBot : null;
  const [name, setName] = React.useState(editing?.name ?? template?.name ?? "");
  // New bots start on the provider's default; an existing bot keeps its own model.
  const [model, setModel] = React.useState(
    editing ? getBotModel(editing, models.default_model ?? "") : (models.default_model ?? ""),
  );
  const [typing, setTyping] = React.useState(false);
  // The list can arrive after the dialog opens: fill the default in if nothing was chosen yet.
  React.useEffect(() => {
    if (!editing && model === "" && models.default_model) {
      setModel(models.default_model);
    }
  }, [editing, model, models.default_model]);
  const modelOptions = React.useMemo(() => {
    const options = models.models.map((m) => ({
      value: m.id,
      label: m.name ? `${m.name} (${m.id})` : m.id,
    }));
    if (model && !options.some((o) => o.value === model)) {
      options.unshift({ value: model, label: model });
    }
    options.push({
      value: OTHER_MODEL,
      label: intl.formatMessage({ id: "bots.modelOther", defaultMessage: "Other…" }),
    });
    return options;
  }, [intl, model, models.models]);
  const rawPrompt = editing?.config["system_prompt"];
  const [prompt, setPrompt] = React.useState(
    typeof rawPrompt === "string" ? rawPrompt : editing ? "" : (template?.prompt ?? ""),
  );
  const [busy, setBusy] = React.useState(false);
  const [look, setLook] = React.useState<BotLook>(() =>
    editing
      ? lookOf(editing.name, editing.config)
      : { shape: "snowy", color: template?.color ?? "tide" },
  );

  const submit = async (event: React.SyntheticEvent): Promise<void> => {
    event.preventDefault();
    if (!name.trim()) {
      return;
    }
    setBusy(true);
    const save = editing ? updateBot : createBot;
    await save(name.trim(), model.trim(), prompt.trim(), look);
    setBusy(false);
  };

  return (
    <form className="stack" onSubmit={(e) => void submit(e)}>
      <div className="bot-dialog__hero">
        <BotAvatar name={name} config={{ avatar: look }} size={112} presence={false} />
        <svg viewBox="0 0 100 10" preserveAspectRatio="none" aria-hidden="true">
          <path d="M0 5 Q15 0 35 5 T70 5 T100 4 V10 H0Z" />
        </svg>
      </div>
      {errorMessage ? <p role="alert">{errorMessage}</p> : null}
      {editing ? null : (
        <div className="stack">
          <span className="ui-field__label">
            <FormattedMessage id="bots.templatesLabel" defaultMessage="Start from a template" />
          </span>
          <ul className="chip-row">
            {botTemplates(intl).map((t) => (
              <li key={t.id}>
                <button
                  type="button"
                  className="chip"
                  aria-pressed={name === t.name && prompt === t.prompt}
                  title={t.about}
                  onClick={() => {
                    setName(t.name);
                    setPrompt(t.prompt);
                    setLook((prev) => ({ ...prev, color: t.color }));
                  }}
                >
                  {t.name}
                </button>
              </li>
            ))}
          </ul>
        </div>
      )}
      <Input
        data-bot-name=""
        label={intl.formatMessage(
          editing
            ? { id: "bots.editNameLabel", defaultMessage: "Edit bot name" }
            : { id: "bots.nameLabel", defaultMessage: "Bot name" },
        )}
        value={name}
        onChange={(e) => {
          setName(e.target.value);
        }}
        required
        maxLength={NAME_LIMIT}
        hint={`${String(name.length)} / ${String(NAME_LIMIT)}`}
      />
      <AvatarPicker look={look} onChange={setLook} />
      {models.detected && !typing ? (
        <Select
          label={intl.formatMessage(
            editing
              ? { id: "bots.editModelLabel", defaultMessage: "Edit primary model" }
              : { id: "bots.modelLabel", defaultMessage: "Primary model" },
          )}
          options={modelOptions}
          value={model}
          onValueChange={(next) => {
            if (next === OTHER_MODEL) {
              setTyping(true);
              return;
            }
            setModel(next);
          }}
        />
      ) : (
        <Input
          label={intl.formatMessage(
            editing
              ? { id: "bots.editModelLabel", defaultMessage: "Edit primary model" }
              : { id: "bots.modelLabel", defaultMessage: "Primary model" },
          )}
          value={model}
          placeholder={models.default_model ?? ""}
          {...(models.detected
            ? {}
            : {
                hint: intl.formatMessage({
                  id: "bots.modelNotDetected",
                  defaultMessage: "Couldn't list models from the provider. Enter a model ID.",
                }),
              })}
          onChange={(e) => {
            setModel(e.target.value);
          }}
        />
      )}
      <Textarea
        label={intl.formatMessage(
          editing
            ? { id: "bots.editSystemPromptLabel", defaultMessage: "Edit system instructions" }
            : { id: "bots.systemPromptLabel", defaultMessage: "System instructions" },
        )}
        value={prompt}
        onChange={(e) => {
          setPrompt(e.target.value);
        }}
      />
      <p className="bot-dialog__note">
        <FormattedMessage
          id="bots.avatarMoodNote"
          defaultMessage="The avatar changes mood as your bot works."
        />
      </p>
      <div className="cluster bot-form__footer">
        {editing ? (
          <Button
            variant="danger"
            onClick={() => {
              setDialog("delete");
            }}
          >
            <FormattedMessage id="bots.delete" defaultMessage="Delete bot" />
          </Button>
        ) : (
          <span />
        )}
        <div className="cluster bot-form__actions">
          <Button
            variant="ghost"
            onClick={() => {
              setDialog(null);
            }}
          >
            <FormattedMessage id="common.cancel" defaultMessage="Cancel" />
          </Button>
          <Button type="submit" variant="primary" disabled={busy}>
            {editing ? (
              <FormattedMessage id="bots.updateBot" defaultMessage="Update bot" />
            ) : (
              <FormattedMessage id="bots.create" defaultMessage="Create bot" />
            )}
          </Button>
        </div>
      </div>
    </form>
  );
}

/** Conversations other bots opened with this bot start with this title prefix. */
const THREAD_PREFIXES = ["Thread: ", "Delegated: "];
const withoutPrefix = (title: string): string => {
  const prefix = THREAD_PREFIXES.find((p) => title.startsWith(p));
  return prefix ? title.slice(prefix.length) : title;
};

function ThreadsTab({ onOpen }: { readonly onOpen: () => void }): React.ReactElement {
  const intl = useIntl();
  const { timeZone } = useUgglaApp();
  const { sessions, selectedBot, selectSession } = useWorkspace();
  const threads = sessions.filter(
    (s) =>
      s.bot_id === selectedBot?.id && THREAD_PREFIXES.some((p) => (s.title ?? "").startsWith(p)),
  );
  if (threads.length === 0) {
    return (
      <p className="bot-panel__empty">
        <FormattedMessage
          id="bots.threadsEmpty"
          defaultMessage="No threads yet. They appear when another bot messages this one."
        />
      </p>
    );
  }
  return (
    <ul className="bot-panel__list">
      {threads.map((thread) => (
        <li key={thread.id}>
          <button
            type="button"
            className="bot-panel__row"
            onClick={() => {
              selectSession(thread);
              onOpen();
            }}
          >
            <span className="bot-panel__row-title">{withoutPrefix(thread.title ?? "")}</span>
            <span className="bot-panel__row-meta">
              {formatExplicitTimestamp(thread.created_at, timeZone, intl.locale)}
            </span>
          </button>
        </li>
      ))}
    </ul>
  );
}

function PagesTab(): React.ReactElement {
  const { api } = useUgglaApp();
  const { selectedBot } = useWorkspace();
  const pages = useQuery({ queryKey: ["pages", "list"], queryFn: () => api.listPages() });
  const mine = (pages.data ?? []).filter((p) => p.bot_id === selectedBot?.id);
  if (pages.isLoading) {
    return (
      <p className="bot-panel__empty">
        <FormattedMessage id="common.loading" defaultMessage="Loading..." />
      </p>
    );
  }
  if (mine.length === 0) {
    return (
      <p className="bot-panel__empty">
        <FormattedMessage
          id="bots.pagesEmpty"
          defaultMessage="No pages yet. Ask this bot to publish one."
        />
      </p>
    );
  }
  return (
    <ul className="bot-panel__list">
      {mine.map((page) => (
        <li key={page.id}>
          <AppLink className="bot-panel__row" to="/pages">
            <span className="bot-panel__row-title">{page.title}</span>
            <span className="bot-panel__row-meta">{page.slug}</span>
          </AppLink>
        </li>
      ))}
    </ul>
  );
}

export function BotDialogs(): React.ReactElement {
  const intl = useIntl();
  const { dialog, setDialog, selectedBot, deleteBot } = useWorkspace();
  const formMode = dialog === "create" || dialog === "configure" ? dialog : null;

  return (
    <>
      <GlassDialog
        open={formMode !== null}
        onOpenChange={(open) => {
          if (!open) {
            setDialog(null);
          }
        }}
      >
        <GlassDialogContent
          className={formMode === "configure" ? "bot-panel" : "ui-dialog-content bot-dialog"}
          aria-describedby={undefined}
          onOpenAutoFocus={(event) => {
            // A new bot starts with its name, not with the first template.
            const field = (event.currentTarget as HTMLElement | null)?.querySelector<HTMLElement>(
              "[data-bot-name]",
            );
            if (formMode === "create" && field) {
              event.preventDefault();
              field.focus();
            }
          }}
          closeLabel={intl.formatMessage({ id: "common.close", defaultMessage: "Close" })}
        >
          <GlassDialogTitle className="ui-dialog-title">
            {formMode === "configure" ? (
              <FormattedMessage id="bots.configure" defaultMessage="Configure bot" />
            ) : (
              <FormattedMessage id="bots.create" defaultMessage="Create bot" />
            )}
          </GlassDialogTitle>
          {formMode === "configure" ? (
            <Tabs defaultValue="settings">
              <TabsList>
                <TabsTrigger value="settings">
                  <FormattedMessage id="bots.tabSettings" defaultMessage="Settings" />
                </TabsTrigger>
                <TabsTrigger value="coworker">Role & limits</TabsTrigger>
                <TabsTrigger value="threads">
                  <FormattedMessage id="bots.tabThreads" defaultMessage="Threads" />
                </TabsTrigger>
                <TabsTrigger value="pages">
                  <FormattedMessage id="bots.tabPages" defaultMessage="Pages" />
                </TabsTrigger>
                <TabsTrigger value="folders">
                  <FormattedMessage id="bots.tabFolders" defaultMessage="Folders" />
                </TabsTrigger>
                <TabsTrigger value="memory">
                  <FormattedMessage id="bots.tabMemory" defaultMessage="Memory" />
                </TabsTrigger>
                <TabsTrigger value="skills">
                  <FormattedMessage id="bots.tabSkills" defaultMessage="Skills" />
                </TabsTrigger>
                <TabsTrigger value="files">
                  <FormattedMessage id="bots.tabFiles" defaultMessage="Files" />
                </TabsTrigger>
              </TabsList>
              <TabsContent value="settings">
                <BotForm mode="configure" />
              </TabsContent>
              <TabsContent value="coworker">
                {selectedBot ? <CoworkerTab botId={selectedBot.id} /> : null}
              </TabsContent>
              <TabsContent value="threads">
                <ThreadsTab
                  onOpen={() => {
                    setDialog(null);
                  }}
                />
              </TabsContent>
              <TabsContent value="pages">
                <PagesTab />
              </TabsContent>
              <TabsContent value="folders">
                {selectedBot ? <FoldersTab botId={selectedBot.id} /> : null}
              </TabsContent>
              <TabsContent value="memory">
                {selectedBot ? (
                  <React.Suspense
                    fallback={
                      <p role="status">
                        <FormattedMessage id="common.loading" defaultMessage="Loading..." />
                      </p>
                    }
                  >
                    <LazyMemoryView bot={selectedBot} />
                  </React.Suspense>
                ) : null}
              </TabsContent>
              <TabsContent value="skills">
                {selectedBot ? (
                  <React.Suspense
                    fallback={
                      <p role="status">
                        <FormattedMessage id="common.loading" defaultMessage="Loading..." />
                      </p>
                    }
                  >
                    <LazySkillsView bot={selectedBot} />
                  </React.Suspense>
                ) : null}
              </TabsContent>
              <TabsContent value="files">
                {selectedBot ? (
                  <React.Suspense
                    fallback={
                      <p role="status">
                        <FormattedMessage id="common.loading" defaultMessage="Loading..." />
                      </p>
                    }
                  >
                    <LazyArtifactsView bot={selectedBot} />
                  </React.Suspense>
                ) : null}
              </TabsContent>
            </Tabs>
          ) : formMode ? (
            <BotForm mode={formMode} />
          ) : null}
        </GlassDialogContent>
      </GlassDialog>

      <ConfirmDialog
        open={dialog === "delete"}
        onOpenChange={(open) => {
          if (!open) {
            setDialog(null);
          }
        }}
        title={intl.formatMessage({ id: "bots.deleteConfirmTitle", defaultMessage: "Delete bot" })}
        description={intl.formatMessage(
          {
            id: "bots.deleteConfirmDescription",
            defaultMessage:
              "Are you sure you want to delete or archive {name}? This action will be recorded in the audit log.",
          },
          { name: selectedBot?.name ?? "" },
        )}
        confirmVariant="danger"
        onConfirm={deleteBot}
      />
    </>
  );
}
