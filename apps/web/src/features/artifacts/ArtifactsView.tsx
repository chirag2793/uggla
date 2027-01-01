import * as React from "react";
import { FormattedMessage, useIntl } from "react-intl";
import type { Artifact, ArtifactKind, BotRecord } from "../../api/types";
import { Files, Search } from "lucide-react";
import { EmptyState } from "../../components/EmptyState";
import { Banner, Input, Select, Skeleton, Tooltip } from "../../components/ui";
import { PageHeader } from "../../components/PageHeader";
import { useUgglaApp } from "../../state/sessionStore";
import { FilePanel } from "./FilePanel";
import { describeError as describe, formatSize, KIND_ICONS, KIND_TONES } from "./fileUtils";
import { SharedFolders } from "./SharedFolders";

const KIND_ORDER: readonly ArtifactKind[] = [
  "document",
  "spreadsheet",
  "presentation",
  "pdf",
  "markdown",
  "image",
  "text",
  "code",
  "archive",
  "other",
];

const KIND_LABELS: Readonly<Record<ArtifactKind, { id: string; defaultMessage: string }>> = {
  document: { id: "files.kind.document", defaultMessage: "Documents" },
  spreadsheet: { id: "files.kind.spreadsheet", defaultMessage: "Spreadsheets" },
  presentation: { id: "files.kind.presentation", defaultMessage: "Presentations" },
  pdf: { id: "files.kind.pdf", defaultMessage: "PDFs" },
  markdown: { id: "files.kind.markdown", defaultMessage: "Notes and reports" },
  image: { id: "files.kind.image", defaultMessage: "Images" },
  text: { id: "files.kind.text", defaultMessage: "Text and data" },
  code: { id: "files.kind.code", defaultMessage: "Code" },
  archive: { id: "files.kind.archive", defaultMessage: "Archives" },
  other: { id: "files.kind.other", defaultMessage: "Other files" },
};

/** A file and the bot that made it. */
interface BotFile {
  readonly bot: BotRecord;
  readonly file: Artifact;
}

const keyOf = (item: BotFile): string => `${item.bot.id}:${item.file.path}`;

/** What the bots have produced, newest first: narrowed by type, bot or name, with a preview of
 *  text, a download, and earlier versions that can be put back. */
export function ArtifactsView({
  bot: fixedBot,
}: {
  /** Set when the view sits inside one bot's own panel: only that bot's files show. */
  readonly bot?: BotRecord | undefined;
} = {}): React.ReactElement {
  const { api, timeZone } = useUgglaApp();
  const intl = useIntl();
  const [bots, setBots] = React.useState<readonly BotRecord[] | null>(fixedBot ? [fixedBot] : null);
  const [files, setFiles] = React.useState<readonly BotFile[] | null>(null);
  const [selected, setSelected] = React.useState<BotFile | null>(null);
  const [error, setError] = React.useState<string | null>(null);
  const [reload, setReload] = React.useState(0);
  const [kind, setKind] = React.useState<ArtifactKind | "all">("all");
  const [pickedBot, setPickedBot] = React.useState("all");
  const [searching, setSearching] = React.useState(false);
  const [query, setQuery] = React.useState("");
  const searchRef = React.useRef<HTMLInputElement>(null);
  React.useEffect(() => {
    if (searching) {
      searchRef.current?.focus();
    }
  }, [searching]);

  React.useEffect(() => {
    let stopped = false;
    const load = async (): Promise<void> => {
      const list = fixedBot ? [fixedBot] : await api.listBots();
      // One bot that cannot be read must not hide the files of the others.
      const results = await Promise.allSettled(list.map((bot) => api.listArtifacts(bot.id)));
      if (stopped) {
        return;
      }
      setBots(list);
      setFiles(
        results.flatMap((result, index) => {
          const bot = list[index];
          return result.status === "fulfilled" && bot
            ? result.value.map((file) => ({ bot, file }))
            : [];
        }),
      );
      const failed = results.find((result) => result.status === "rejected");
      setError(failed ? describe(failed.reason) : null);
    };
    load().catch((err: unknown) => {
      if (!stopped) {
        setError(describe(err));
      }
    });
    return () => {
      stopped = true;
    };
  }, [api, fixedBot, reload]);

  const needle = query.trim().toLowerCase();
  const all = files ?? [];
  const kindsPresent = KIND_ORDER.filter((k) => all.some((item) => item.file.kind === k));
  const shown = all
    .filter(
      ({ bot, file }) =>
        (kind === "all" || file.kind === kind) &&
        (pickedBot === "all" || bot.id === pickedBot) &&
        (needle === "" || file.name.toLowerCase().includes(needle)),
    )
    .sort((a, b) => b.file.modified_at.localeCompare(a.file.modified_at));
  const onlyBot = bots?.length === 1 ? bots[0] : bots?.find((bot) => bot.id === pickedBot);
  const searchLabel = intl.formatMessage({ id: "files.search", defaultMessage: "Search files" });

  const fileRow = (item: BotFile): React.ReactElement => {
    const { bot, file } = item;
    const Icon = KIND_ICONS[file.kind];
    return (
      <li key={keyOf(item)}>
        <button
          type="button"
          className="list-row"
          aria-current={selected !== null && keyOf(selected) === keyOf(item) ? "true" : undefined}
          onClick={() => {
            setSelected(item);
          }}
        >
          <span className="list-row__tile" data-tone={KIND_TONES[file.kind]} aria-hidden="true">
            <Icon size={20} strokeWidth={1.75} />
          </span>
          <span className="list-row__text">
            <span className="list-row__title">{file.path}</span>
            <span className="list-row__meta">
              {fixedBot ? null : `${bot.name} · `}
              {intl.formatDate(file.modified_at, { month: "short", day: "numeric", timeZone })}
              {` · ${formatSize(file.size)}`}
            </span>
          </span>
        </button>
      </li>
    );
  };

  return (
    <section className="work-page" aria-labelledby="files-title">
      <PageHeader
        titleId="files-title"
        level={fixedBot ? 3 : 2}
        hideTitle={fixedBot === undefined}
        title={<FormattedMessage id="files.title" defaultMessage="Files" />}
        description={
          <FormattedMessage
            id="files.description"
            defaultMessage="What each bot has made. Download anything, read text in place, and put back an earlier version of a file."
          />
        }
      />
      {error !== null ? (
        <Banner variant="danger" role="alert">
          {error}
        </Banner>
      ) : null}
      {files === null && error === null ? (
        <div className="list-rows" role="status">
          <span className="sr-only">
            <FormattedMessage id="common.loading" defaultMessage="Loading..." />
          </span>
          <Skeleton height="4rem" />
          <Skeleton height="4rem" />
          <Skeleton height="4rem" />
        </div>
      ) : null}
      {bots !== null && bots.length === 0 ? (
        <p>
          <FormattedMessage id="botPicker.empty" defaultMessage="Create a bot first." />
        </p>
      ) : null}
      {files !== null && files.length === 0 && error === null && bots?.[0] ? (
        <EmptyState
          bot={bots[0]}
          icon={Files}
          title={intl.formatMessage({ id: "files.emptyTitle", defaultMessage: "No files yet" })}
        >
          <FormattedMessage
            id="files.emptyText"
            defaultMessage="Ask {botName} to write a report or a spreadsheet, and it shows up here."
            values={{ botName: bots[0].name }}
          />
        </EmptyState>
      ) : null}
      {all.length > 0 ? (
        <div className="files-layout" data-open={selected !== null ? "true" : "false"}>
          <div className="files-layout__list">
            <div className="filter-row">
              <Select
                hideLabel
                label={intl.formatMessage({ id: "files.filterType", defaultMessage: "Type" })}
                value={kind}
                options={[
                  {
                    value: "all",
                    label: intl.formatMessage({
                      id: "files.allTypes",
                      defaultMessage: "All types",
                    }),
                  },
                  ...kindsPresent.map((k) => ({
                    value: k,
                    label: intl.formatMessage(KIND_LABELS[k]),
                  })),
                ]}
                onValueChange={(next) => {
                  setKind(next as ArtifactKind | "all");
                }}
              />
              {bots !== null && bots.length > 1 ? (
                <Select
                  hideLabel
                  label={intl.formatMessage({ id: "files.filterBot", defaultMessage: "Bot" })}
                  value={pickedBot}
                  options={[
                    {
                      value: "all",
                      label: intl.formatMessage({
                        id: "files.allBots",
                        defaultMessage: "All bots",
                      }),
                    },
                    ...bots.map((bot) => ({ value: bot.id, label: bot.name })),
                  ]}
                  onValueChange={setPickedBot}
                />
              ) : null}
              <div className="filter-row__end">
                {searching ? (
                  <Input
                    className="work-search"
                    type="search"
                    hideLabel
                    ref={searchRef}
                    label={searchLabel}
                    placeholder={searchLabel}
                    value={query}
                    onChange={(event) => {
                      setQuery(event.target.value);
                    }}
                  />
                ) : null}
                <Tooltip content={searchLabel}>
                  <button
                    type="button"
                    className="icon-button"
                    aria-label={searchLabel}
                    aria-expanded={searching}
                    onClick={() => {
                      setSearching((open) => !open);
                      setQuery("");
                    }}
                  >
                    <Search size={20} strokeWidth={1.75} aria-hidden="true" />
                  </button>
                </Tooltip>
              </div>
            </div>
            {shown.length === 0 ? (
              <p>
                <FormattedMessage id="files.noMatch" defaultMessage="No files match." />
              </p>
            ) : (
              <ul
                className="list-rows"
                aria-label={intl.formatMessage({ id: "files.title", defaultMessage: "Files" })}
              >
                {shown.map(fileRow)}
              </ul>
            )}
          </div>
          {selected !== null ? (
            <aside
              className="file-panel"
              aria-label={intl.formatMessage(
                { id: "files.panelLabel", defaultMessage: "{name}" },
                { name: selected.file.name },
              )}
            >
              <FilePanel
                key={keyOf(selected)}
                botId={selected.bot.id}
                file={selected.file}
                onClose={() => {
                  setSelected(null);
                }}
                onRestored={() => {
                  setReload((n) => n + 1);
                }}
              />
            </aside>
          ) : null}
        </div>
      ) : null}
      {onlyBot ? <SharedFolders botId={onlyBot.id} /> : null}
    </section>
  );
}
