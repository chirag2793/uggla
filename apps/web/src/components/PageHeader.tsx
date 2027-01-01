import type * as React from "react";

export interface PageHeaderProps {
  readonly title: React.ReactNode;
  /** The id the page's `aria-labelledby` points at. */
  readonly titleId?: string;
  /** 1 for a page of its own, 2 under a section's title, 3 inside a bot's panel. */
  readonly level?: 1 | 2 | 3;
  /** The tab above already shows the title: keep it for screen readers only. */
  readonly hideTitle?: boolean;
  readonly description?: React.ReactNode;
  /** Buttons and pickers, at the end of the row. */
  readonly actions?: React.ReactNode;
}

/** The head of every page: title, one line about it, and its actions, always in the same place. */
export function PageHeader({
  title,
  titleId,
  level = 1,
  hideTitle = false,
  description,
  actions,
}: PageHeaderProps): React.ReactElement {
  const Heading = `h${String(level)}` as "h1" | "h2" | "h3";
  const bare = hideTitle && description == null && actions == null;
  return (
    <header className={bare ? "sr-only" : "page-head"} data-level={level}>
      <div className="page-head__text">
        <Heading id={titleId} className={hideTitle ? "sr-only" : "page-head__title"}>
          {title}
        </Heading>
        {description == null ? null : <p className="page-head__description">{description}</p>}
      </div>
      {actions == null ? null : <div className="page-head__actions">{actions}</div>}
    </header>
  );
}
