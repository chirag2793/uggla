import * as React from "react";
import { Bot, Check, Copy, FileText, Trash2 } from "lucide-react";
import { FormattedMessage, useIntl } from "react-intl";
import type { PageSummary, PageView } from "../../api/types";
import { copyText } from "../../components/copyText";
import { EmptyState } from "../../components/EmptyState";
import { SafeMarkdown } from "../../components/SafeMarkdown";
import { Badge, Banner, Button, Card, Input, Skeleton } from "../../components/ui";
import { PageHeader } from "../../components/PageHeader";
import { formatExplicitTimestamp } from "../../i18n";
import { useUgglaApp } from "../../state/sessionStore";

/** Reports and dashboards the bots have written, for anyone in the organisation to read. */
/**
 * Bots usually start a page with its title as a "# Heading". The card header already shows the
 * title, so a first heading that repeats it is dropped; any other first heading stays.
 */
export function withoutRepeatedTitle(content: string, title: string): string {
  const match = /^\s*#\s+(.+?)\s*#*\s*(?:\r?\n|$)/.exec(content);
  if (!match?.[1]) return content;
  const norm = (text: string): string => text.trim().replace(/\s+/g, " ").toLowerCase();
  return norm(match[1]) === norm(title)
    ? content.slice(match[0].length).replace(/^\s*\n/, "")
    : content;
}

export function PagesView(): React.ReactElement {
  const { api, timeZone } = useUgglaApp();
  const intl = useIntl();
  const [pages, setPages] = React.useState<readonly PageSummary[] | null>(null);
  const [selectedId, setSelectedId] = React.useState<string | null>(null);
  const [open, setOpen] = React.useState<PageView | null>(null);
  const [loadingPage, setLoadingPage] = React.useState(false);
  const [error, setError] = React.useState<string | null>(null);
  const [reload, setReload] = React.useState(0);
  const [query, setQuery] = React.useState("");
  const [copied, setCopied] = React.useState(false);

  React.useEffect(() => {
    let stopped = false;
    api
      .listPages()
      .then((next) => {
        if (!stopped) {
          const sorted = [...next].sort((a, b) => b.updated_at.localeCompare(a.updated_at));
          setPages(sorted);
          setSelectedId((prev) => {
            if (prev !== null && sorted.some((p) => p.id === prev)) {
              return prev;
            }
            return sorted[0]?.id ?? null;
          });
          setError(null);
        }
      })
      .catch((err: unknown) => {
        if (!stopped) {
          setError(err instanceof Error ? err.message : String(err));
        }
      });
    return () => {
      stopped = true;
    };
  }, [api, reload]);

  React.useEffect(() => {
    if (selectedId === null) {
      setOpen(null);
      setLoadingPage(false);
      return;
    }
    let stopped = false;
    setLoadingPage(true);
    setCopied(false);
    api
      .getPage(selectedId)
      .then((page) => {
        if (!stopped) {
          setOpen(page);
          setError(null);
          setLoadingPage(false);
        }
      })
      .catch((err: unknown) => {
        if (!stopped) {
          // The page that was open belongs to another item; leaving it up would show it under
          // the new item's name in the list.
          setOpen(null);
          setError(err instanceof Error ? err.message : String(err));
          setLoadingPage(false);
        }
      });
    return () => {
      stopped = true;
    };
  }, [api, selectedId]);

  React.useEffect(() => {
    if (!copied) return;
    const timer = window.setTimeout(() => {
      setCopied(false);
    }, 1800);
    return () => {
      window.clearTimeout(timer);
    };
  }, [copied]);

  const remove = (id: string): void => {
    api
      .deletePage(id)
      .then(() => {
        setSelectedId(null);
        setOpen(null);
        setReload((n) => n + 1);
      })
      .catch((err: unknown) => {
        setError(err instanceof Error ? err.message : String(err));
      });
  };

  const handleCopy = (): void => {
    if (!open) return;
    void copyText(open.content).then((ok) => {
      if (ok) {
        setCopied(true);
      }
    });
  };

  const needle = query.trim().toLowerCase();
  const shown = React.useMemo(
    () =>
      (pages ?? []).filter(
        (p) =>
          needle === "" ||
          p.title.toLowerCase().includes(needle) ||
          p.bot_name.toLowerCase().includes(needle),
      ),
    [pages, needle],
  );

  // A search that hides the page being read moves the reader to the first match, or empties it
  // when nothing matches, so the reader never shows a page the list does not.
  React.useEffect(() => {
    if (pages === null) {
      return;
    }
    setSelectedId((prev) =>
      prev !== null && shown.some((p) => p.id === prev) ? prev : (shown[0]?.id ?? null),
    );
  }, [pages, shown]);

  return (
    <section className="work-page pages-page" aria-labelledby="pages-title">
      <PageHeader
        titleId="pages-title"
        level={2}
        hideTitle
        title={<FormattedMessage id="pages.title" defaultMessage="Pages" />}
        description={
          <FormattedMessage
            id="pages.description"
            defaultMessage="Reports and summaries your bots keep up to date. Ask a bot to write one."
          />
        }
        actions={
          pages !== null && pages.length > 0 ? (
            <div className="work-page__tools">
              <Input
                className="work-search"
                type="search"
                hideLabel
                label={intl.formatMessage({ id: "pages.search", defaultMessage: "Search pages" })}
                placeholder={intl.formatMessage({
                  id: "pages.searchPlaceholder",
                  defaultMessage: "Search pages",
                })}
                value={query}
                onChange={(event) => {
                  setQuery(event.target.value);
                }}
              />
            </div>
          ) : null
        }
      />
      {error !== null ? (
        <Banner variant="danger" role="alert">
          {error}
        </Banner>
      ) : null}
      {pages === null && error === null ? (
        <div className="pages" role="status">
          <span className="sr-only">
            <FormattedMessage id="common.loading" defaultMessage="Loading..." />
          </span>
          <div className="pages__sidebar work-page__section">
            <Skeleton height="4.25rem" />
            <Skeleton height="4.25rem" />
          </div>
          <Card className="pages__reader">
            <div className="stack">
              <Skeleton width="55%" height="1.75rem" />
              <Skeleton width="35%" height="1rem" />
              <Skeleton height="1rem" />
              <Skeleton height="1rem" />
              <Skeleton width="80%" height="1rem" />
            </div>
          </Card>
        </div>
      ) : null}
      {pages !== null && pages.length === 0 ? (
        <EmptyState
          icon={FileText}
          title={intl.formatMessage({
            id: "pages.emptyTitle",
            defaultMessage: "Nothing published yet",
          })}
        >
          <FormattedMessage
            id="pages.empty"
            defaultMessage="No pages yet. Try asking a bot to write a weekly report."
          />
        </EmptyState>
      ) : null}
      {pages !== null && pages.length > 0 ? (
        <div className="pages">
          <aside className="pages__sidebar work-page__section">
            <div className="pages__sidebar-head">
              <h2>
                <FormattedMessage id="pages.publishedTitle" defaultMessage="Published" />
              </h2>
              <Badge variant="neutral">{shown.length}</Badge>
            </div>
            {shown.length === 0 ? (
              <p className="pages__no-match">
                <FormattedMessage id="pages.noMatch" defaultMessage="No pages match your search." />
              </p>
            ) : (
              <ul
                className="list-rows"
                aria-label={intl.formatMessage({ id: "pages.list", defaultMessage: "Pages" })}
              >
                {shown.map((page) => (
                  <li key={page.id}>
                    <button
                      type="button"
                      className="list-row"
                      aria-current={page.id === selectedId ? "true" : undefined}
                      onClick={() => {
                        setSelectedId(page.id);
                      }}
                    >
                      <span className="list-row__tile" data-tone="info" aria-hidden="true">
                        <FileText size={20} strokeWidth={1.75} />
                      </span>
                      <span className="list-row__text">
                        <span className="list-row__title">{page.title}</span>
                        <span className="list-row__meta">
                          {page.bot_name} · v{page.version} ·{" "}
                          {intl.formatDate(page.updated_at, {
                            month: "short",
                            day: "numeric",
                            timeZone,
                          })}
                        </span>
                      </span>
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </aside>
          <Card className="pages__reader">
            {loadingPage && open?.id !== selectedId ? (
              <div className="stack" role="status">
                <span className="sr-only">
                  <FormattedMessage id="common.loading" defaultMessage="Loading..." />
                </span>
                <Skeleton width="45%" height="1.25rem" />
                <Skeleton width="65%" height="1.75rem" />
                <Skeleton height="1rem" />
                <Skeleton height="1rem" />
                <Skeleton width="78%" height="1rem" />
              </div>
            ) : open !== null && open.id === selectedId ? (
              <>
                <header className="pages__head">
                  <div className="pages__head-bar">
                    <div className="pages__reader-meta">
                      <span className="pages__meta-pill">
                        <Bot size={14} aria-hidden="true" />
                        <span>{open.bot_name}</span>
                      </span>
                      <Badge variant="neutral">v{open.version}</Badge>
                      <span className="pages__meta-time">
                        {formatExplicitTimestamp(open.updated_at, timeZone)}
                      </span>
                      {open.tainted ? (
                        <Badge variant="taint">
                          <FormattedMessage
                            id="pages.tainted"
                            defaultMessage="Written after reading untrusted content"
                          />
                        </Badge>
                      ) : null}
                    </div>
                    <div className="pages__actions">
                      <Button variant="secondary" size="sm" onClick={handleCopy}>
                        {copied ? (
                          <Check size={14} aria-hidden="true" />
                        ) : (
                          <Copy size={14} aria-hidden="true" />
                        )}
                        <span>
                          {copied ? (
                            <FormattedMessage id="pages.copied" defaultMessage="Copied" />
                          ) : (
                            <FormattedMessage id="pages.copy" defaultMessage="Copy" />
                          )}
                        </span>
                      </Button>
                      <Button
                        variant="ghost"
                        size="sm"
                        className="pages__delete"
                        onClick={() => {
                          remove(open.id);
                        }}
                      >
                        <Trash2 size={14} aria-hidden="true" />
                        <span>
                          <FormattedMessage id="pages.delete" defaultMessage="Delete" />
                        </span>
                      </Button>
                    </div>
                  </div>
                  <h2 className="pages__reader-title">{open.title}</h2>
                </header>
                <div className="pages__prose">
                  <SafeMarkdown content={withoutRepeatedTitle(open.content, open.title)} />
                </div>
              </>
            ) : (
              <EmptyState
                icon={FileText}
                title={intl.formatMessage({
                  id: "pages.selectTitle",
                  defaultMessage: "Select a page",
                })}
              >
                <FormattedMessage
                  id="pages.selectHint"
                  defaultMessage="Choose a report on the left to read its full contents."
                />
              </EmptyState>
            )}
          </Card>
        </div>
      ) : null}
    </section>
  );
}
