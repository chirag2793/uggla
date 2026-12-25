import * as React from "react";
import { Bell, CheckSquare } from "lucide-react";
import { FormattedMessage, useIntl } from "react-intl";
import { ChatApps } from "./ChatApps";
import type { ChannelSettings, NotificationView, WorkItemView } from "../../api/client";
import { EmptyState } from "../../components/EmptyState";
import { Badge, Banner, Button, Card, Input, Skeleton } from "../../components/ui";
import { startVisibleInterval } from "../../state/polling";
import { useUgglaApp } from "../../state/sessionStore";
import { DigestCard } from "../coworker/DigestCard";

/** What the bots tell you, the work they track for days, and where they reach you. */
export function WorkView(): React.ReactElement {
  const { api } = useUgglaApp();
  const intl = useIntl();
  const [notes, setNotes] = React.useState<NotificationView[]>([]);
  const [items, setItems] = React.useState<WorkItemView[]>([]);
  const [channels, setChannels] = React.useState<ChannelSettings>({});
  const [status, setStatus] = React.useState<string>("");
  // Until the first answer arrives, an empty list does not mean there is nothing.
  const [loaded, setLoaded] = React.useState(false);
  const [failed, setFailed] = React.useState(false);
  // An action (mark read, mark done) that the server refused.
  const [actionFailed, setActionFailed] = React.useState<string | null>(null);
  // The newest request started. An answer from an older one that arrives late is dropped, so a
  // slow poll cannot put old data over a refresh that has already landed.
  const latest = React.useRef(0);
  // True while the channels form holds edits that were not saved. A refresh must not replace them.
  const unsaved = React.useRef(false);

  const load = React.useCallback(async (): Promise<boolean> => {
    latest.current += 1;
    const mine = latest.current;
    try {
      const [n, w, c] = await Promise.all([
        api.listNotifications(),
        api.listWorkItems(),
        api.getChannels(),
      ]);
      if (mine !== latest.current) {
        return true;
      }
      setNotes(n);
      setItems(w);
      if (!unsaved.current) {
        setChannels(c);
      }
      setLoaded(true);
      setFailed(false);
      return true;
    } catch {
      if (mine === latest.current) {
        setFailed(true);
      }
      return false;
    }
  }, [api]);

  React.useEffect(() => {
    void load();
    return startVisibleInterval(load, 15000, true);
  }, [load]);

  const failure = (e: unknown): string =>
    e instanceof Error
      ? e.message
      : intl.formatMessage({
          id: "work.actionFailed",
          defaultMessage: "That did not go through. Try again.",
        });

  const unread = notes.filter((n) => !n.read).length;

  function editChannels(next: ChannelSettings): void {
    unsaved.current = true;
    setChannels(next);
  }

  async function saveChannels(): Promise<void> {
    try {
      const saved = await api.putChannels(channels);
      // A read that started before this save would bring back the old settings.
      latest.current += 1;
      unsaved.current = false;
      setChannels(saved);
      setStatus(intl.formatMessage({ id: "work.saved", defaultMessage: "Saved." }));
    } catch (e) {
      setStatus(
        e instanceof Error
          ? e.message
          : intl.formatMessage({ id: "work.saveFailed", defaultMessage: "Could not save." }),
      );
    }
  }

  async function sendTest(): Promise<void> {
    try {
      const res = await api.testNotification();
      setStatus(
        intl.formatMessage(
          { id: "work.testSent", defaultMessage: "Test sent to: {targets}" },
          { targets: res.delivered.join(", ") },
        ),
      );
      await load();
    } catch (e) {
      setStatus(failure(e));
    }
  }

  async function setItemStatus(id: string, next: string): Promise<void> {
    try {
      await api.updateWorkItem(id, { status: next });
      setActionFailed(null);
      await load();
    } catch (e) {
      setActionFailed(failure(e));
    }
  }

  async function markRead(id: string): Promise<void> {
    try {
      await api.markNotificationRead(id);
      setActionFailed(null);
      await load();
    } catch (e) {
      setActionFailed(failure(e));
    }
  }

  const email = channels.email ?? { host: "", port: 25, from: "", to: "" };

  return (
    <section className="work-page" data-testid="work-view" aria-labelledby="work-title">
      <header className="work-page__head">
        <div className="work-page__intro">
          <h1 id="work-title">
            <FormattedMessage id="work.title" defaultMessage="Work" />
          </h1>
        </div>
      </header>
      {failed ? (
        <Banner
          variant="danger"
          role="alert"
          title={intl.formatMessage({
            id: "error.genericTitle",
            defaultMessage: "Something went wrong",
          })}
          actions={
            <Button
              variant="secondary"
              size="sm"
              onClick={() => {
                void load();
              }}
            >
              <FormattedMessage id="error.retry" defaultMessage="Retry" />
            </Button>
          }
        >
          <FormattedMessage
            id="work.loadFailed"
            defaultMessage="Could not load your work. Trying again shortly."
          />
        </Banner>
      ) : null}
      {actionFailed !== null ? (
        <Banner
          variant="danger"
          role="alert"
          title={intl.formatMessage({
            id: "error.genericTitle",
            defaultMessage: "Something went wrong",
          })}
        >
          {actionFailed}
        </Banner>
      ) : null}
      <Card
        as="section"
        title={
          <span className="cluster">
            <span>
              <FormattedMessage id="work.notificationsTitle" defaultMessage="Notifications" />
            </span>
            {unread > 0 ? (
              <Badge variant="info">
                <FormattedMessage
                  id="work.unreadCount"
                  defaultMessage="{count} new"
                  values={{ count: unread }}
                />
              </Badge>
            ) : null}
          </span>
        }
      >
        {!loaded && !failed ? (
          <div className="stack" role="status">
            <span className="sr-only">
              <FormattedMessage id="common.loading" defaultMessage="Loading..." />
            </span>
            <Skeleton height="3.25rem" />
            <Skeleton height="3.25rem" />
          </div>
        ) : null}
        {loaded && notes.length === 0 ? (
          <EmptyState
            icon={Bell}
            title={intl.formatMessage({
              id: "work.notificationsEmptyTitle",
              defaultMessage: "All caught up",
            })}
          >
            <FormattedMessage
              id="work.notificationsEmpty"
              defaultMessage="Nothing yet. Bots tell you here when they finish or need you."
            />
          </EmptyState>
        ) : null}
        {notes.length > 0 ? (
          <ul className="stack work-note-list" data-testid="notification-list">
            {notes.map((n) => (
              <li key={n.id} className={n.read ? "work-note work-note--read" : "work-note"}>
                <div className="work-note__body">
                  <div className="work-note__head">
                    <strong>
                      {n.bot_name}: {n.title}
                    </strong>
                    <span className="work-note__time">
                      {new Date(n.created_at).toLocaleString()}
                    </span>
                  </div>
                  <p className="work-note__msg">{n.message}</p>
                  <div className="work-note__head">
                    <small className="work-note__time">
                      <FormattedMessage
                        id="work.sentTo"
                        defaultMessage="Sent to: {targets}"
                        values={{ targets: n.delivered.join(", ") }}
                      />
                    </small>
                    {!n.read ? (
                      <Button size="sm" variant="ghost" onClick={() => void markRead(n.id)}>
                        <FormattedMessage id="work.markRead" defaultMessage="Mark read" />
                      </Button>
                    ) : null}
                  </div>
                </div>
              </li>
            ))}
          </ul>
        ) : null}
      </Card>
      <Card
        as="section"
        title={intl.formatMessage({
          id: "work.tasksTitle",
          defaultMessage: "Tasks the bots own",
        })}
      >
        {!loaded && !failed ? (
          <div className="stack" role="status">
            <span className="sr-only">
              <FormattedMessage id="common.loading" defaultMessage="Loading..." />
            </span>
            <Skeleton height="2.75rem" />
            <Skeleton height="2.75rem" />
          </div>
        ) : null}
        {loaded && items.length === 0 ? (
          <EmptyState
            icon={CheckSquare}
            title={intl.formatMessage({
              id: "work.tasksEmptyTitle",
              defaultMessage: "No tracked tasks",
            })}
          >
            <FormattedMessage
              id="work.tasksEmpty"
              defaultMessage="No tracked tasks. Bots add them with create_task."
            />
          </EmptyState>
        ) : null}
        {items.length > 0 ? (
          /* A phone cannot fit six columns: the table scrolls inside its card. */
          /* Focusable so a keyboard can scroll it (WCAG 2.1.1). */
          <div
            className="table-scroll"
            role="region"
            aria-label={intl.formatMessage({
              id: "work.trackedTasksAria",
              defaultMessage: "Tracked tasks",
            })}
            // eslint-disable-next-line jsx-a11y/no-noninteractive-tabindex
            tabIndex={0}
          >
            <table className="usage-table" data-testid="work-items">
              <thead>
                <tr>
                  <th>
                    <FormattedMessage id="work.colTask" defaultMessage="Task" />
                  </th>
                  <th>
                    <FormattedMessage id="work.colStatus" defaultMessage="Status" />
                  </th>
                  <th>
                    <FormattedMessage id="work.colDue" defaultMessage="Due" />
                  </th>
                  <th>
                    <FormattedMessage id="work.colWaitingOn" defaultMessage="Waiting on" />
                  </th>
                  <th>
                    <FormattedMessage id="work.colCheckBack" defaultMessage="Check back" />
                  </th>
                  <th />
                </tr>
              </thead>
              <tbody>
                {items.map((w) => (
                  <tr key={w.id}>
                    <td>{w.title}</td>
                    <td>
                      <Badge>{w.status}</Badge>
                    </td>
                    <td>{w.due ?? "-"}</td>
                    <td>{w.waiting_on ?? "-"}</td>
                    <td>{w.check_back_at ? new Date(w.check_back_at).toLocaleString() : "-"}</td>
                    <td>
                      {w.status !== "done" ? (
                        <Button
                          size="sm"
                          variant="ghost"
                          onClick={() => void setItemStatus(w.id, "done")}
                        >
                          <FormattedMessage id="work.markDone" defaultMessage="Mark done" />
                        </Button>
                      ) : null}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        ) : null}
      </Card>
      <DigestCard />
      <Card
        as="section"
        title={intl.formatMessage({
          id: "work.channelsTitle",
          defaultMessage: "Where bots reach you",
        })}
      >
        <div className="stack">
          <Input
            label={intl.formatMessage({
              id: "work.slackLabel",
              defaultMessage: "Slack incoming webhook URL",
            })}
            value={channels.slack_webhook_url ?? ""}
            onChange={(e) => {
              editChannels({ ...channels, slack_webhook_url: e.target.value });
            }}
            placeholder="https://hooks.slack.com/services/..."
          />
          <div className="work-form-grid work-form-grid--two">
            {(["host", "port", "from", "to"] as const).map((field) => (
              <Input
                key={field}
                label={intl.formatMessage(
                  { id: "work.emailFieldLabel", defaultMessage: "Email {field}" },
                  { field: field === "host" ? "SMTP host" : field },
                )}
                type={field === "port" ? "number" : "text"}
                value={String(email[field])}
                onChange={(e) => {
                  editChannels({
                    ...channels,
                    email: {
                      ...email,
                      [field]: field === "port" ? Number(e.target.value) || 0 : e.target.value,
                    },
                  });
                }}
              />
            ))}
          </div>
          <div className="cluster">
            <Button onClick={() => void saveChannels()}>
              <FormattedMessage id="work.saveChannels" defaultMessage="Save channels" />
            </Button>
            <Button variant="secondary" onClick={() => void sendTest()}>
              <FormattedMessage id="work.sendTest" defaultMessage="Send a test" />
            </Button>
          </div>
          {status ? <p role="status">{status}</p> : null}
        </div>
      </Card>
      <ChatApps />
    </section>
  );
}
