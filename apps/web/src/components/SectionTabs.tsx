import * as React from "react";
import { FormattedMessage, useIntl } from "react-intl";
import type { NavSection } from "../routes/navigation";
import { useSlidingIndicator } from "./glass/indicator";
import { PageHeader } from "./PageHeader";
import { AppLink } from "./ui";

/** The title and tabs of a group of pages. It stays in place while the page under it changes, so
 *  the line under the open tab can slide. */
export function SectionTabs({
  section,
  currentPath,
  actions,
}: {
  readonly section: NavSection;
  readonly currentPath: string;
  readonly actions?: React.ReactNode;
}): React.ReactElement {
  const intl = useIntl();
  const navRef = React.useRef<HTMLElement>(null);
  const markerRef = React.useRef<HTMLSpanElement>(null);
  useSlidingIndicator(navRef, markerRef, { selected: '[aria-current="page"]' });
  return (
    <div className="section-head">
      <PageHeader title={<FormattedMessage id={section.messageId} />} actions={actions} />
      <nav
        ref={navRef}
        className="section-tabs"
        aria-label={intl.formatMessage({ id: section.messageId })}
      >
        {section.tabs.map((tab) => (
          <AppLink
            key={tab.to}
            to={tab.to}
            className="section-tabs__tab"
            data-testid={tab.testId}
            aria-current={tab.to === currentPath ? "page" : undefined}
          >
            <FormattedMessage id={tab.messageId} />
          </AppLink>
        ))}
        <span ref={markerRef} className="section-tabs__marker" aria-hidden="true" />
      </nav>
    </div>
  );
}
