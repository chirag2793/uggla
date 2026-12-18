import * as React from "react";
import type { ChannelSettings, NotificationView, WorkItemView } from "../../api/client";
import { Badge, Button, Card, Input } from "../../components/ui";
import { useUgglaApp } from "../../state/sessionStore";
import { DigestCard } from "../coworker/DigestCard";

/** What the bots tell you, the work they track for days, and where they reach you. */
export function WorkView(): React.ReactElement {
  const { api } = useUgglaApp();
  const [notes, setNotes] = React.useState<NotificationView[]>([]);
  const [items, setItems] = React.useState<WorkItemView[]>([]);
  const [channels, setChannels] = React.useState<ChannelSettings>({});
  const [status, setStatus] = React.useState<string>("");
  // Until the first answer arrives, an empty list does not mean there is nothing.
  const [loaded, setLoaded] = React.useState(false);
  const [failed, setFailed] = React.useState(false);

  const load = React.useCallback(async () => {
    try {
      const [n, w, c] = await Promise.all([
        api.listNotifications(),
        api.listWorkItems(),
        api.getChannels(),
      ]);
      setNotes(n);
      setItems(w);
      setChannels(c);
      setLoaded(true);
      setFailed(false);
    } catch {
      setFailed(true);
    }
  }, [api]);

  React.useEffect(() => {
    void load();
    const timer = window.setInterval(() => void load(), 15000);
    return () => {
      window.clearInterval(timer);
    };
  }, [load]);

  const unread = notes.filter((n) => !n.read).length;

  async function saveChannels(): Promise<void> {
    try {
      setChannels(await api.putChannels(channels));
      setStatus("Saved.");
    } catch (e) {
      setStatus(e instanceof Error ? e.message : "Could not save.");
    }
  }

  async function sendTest(): Promise<void> {
    const res = await api.testNotification();
    setStatus("Test sent to: " + res.delivered.join(", "));
    await load();
  }

  async function setItemStatus(id: string, next: string): Promise<void> {
    await api.updateWorkItem(id, { status: next });
    await load();
  }

  const email = channels.email ?? { host: "", port: 25, from: "", to: "" };

  return (
    <section className="work-page" data-testid="work-view" aria-labelledby="work-title">
      <header className="work-page__head">
        <div className="work-page__intro">
          <h1 id="work-title">Work</h1>
        </div>
      </header>
      {failed ? <p role="alert">Could not load your work. Trying again shortly.</p> : null}
      <Card
        as="section"
        title={
          <span className="cluster">
            <span>Notifications</span>
            {unread > 0 ? <Badge variant="info">{unread} new</Badge> : null}
          </span>
        }
      >
        {!loaded && !failed ? <p>Loading...</p> : null}
        {loaded && notes.length === 0 ? (
          <p>Nothing yet. Bots tell you here when they finish or need you.</p>
        ) : null}
        <ul
          className="stack"
          style={{ listStyle: "none", margin: 0, padding: 0 }}
          data-testid="notification-list"
        >
          {notes.map((n) => (
            <li key={n.id} style={n.read ? { opacity: 0.7 } : undefined}>
              <div className="stack" style={{ gap: "var(--space-1)" }}>
                <div className="cluster" style={{ justifyContent: "space-between" }}>
                  <strong>
                    {n.bot_name}: {n.title}
                  </strong>
                  <span>{new Date(n.created_at).toLocaleString()}</span>
                </div>
                <p style={{ margin: 0 }}>{n.message}</p>
                <div className="cluster" style={{ justifyContent: "space-between" }}>
                  <small>Sent to: {n.delivered.join(", ")}</small>
                  {!n.read ? (
                    <Button
                      size="sm"
                      variant="ghost"
                      onClick={() => void api.markNotificationRead(n.id).then(load)}
                    >
                      Mark read
                    </Button>
                  ) : null}
                </div>
              </div>
            </li>
          ))}
        </ul>
      </Card>
      <Card as="section" title="Tasks the bots own">
        {!loaded && !failed ? <p>Loading...</p> : null}
        {loaded && items.length === 0 ? (
          <p>No tracked tasks. Bots add them with create_task.</p>
        ) : null}
        {/* A phone cannot fit six columns: the table scrolls inside its card. */}
        {/* Focusable so a keyboard can scroll it (WCAG 2.1.1). */}
        {/* eslint-disable-next-line jsx-a11y/no-noninteractive-tabindex */}
        <div className="table-scroll" role="region" aria-label="Tracked tasks" tabIndex={0}>
          <table className="w-full text-left" data-testid="work-items">
            <thead>
              <tr>
                <th>Task</th>
                <th>Status</th>
                <th>Due</th>
                <th>Waiting on</th>
                <th>Check back</th>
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
                        Mark done
                      </Button>
                    ) : null}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </Card>
      <DigestCard />
      <Card as="section" title="Where bots reach you">
        <div className="stack">
          <Input
            label="Slack incoming webhook URL"
            value={channels.slack_webhook_url ?? ""}
            onChange={(e) => {
              setChannels({ ...channels, slack_webhook_url: e.target.value });
            }}
            placeholder="https://hooks.slack.com/services/..."
          />
          <div className="work-form-grid work-form-grid--two">
            {(["host", "port", "from", "to"] as const).map((field) => (
              <Input
                key={field}
                label={`Email ${field === "host" ? "SMTP host" : field}`}
                type={field === "port" ? "number" : "text"}
                value={String(email[field])}
                onChange={(e) => {
                  setChannels({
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
            <Button onClick={() => void saveChannels()}>Save channels</Button>
            <Button variant="secondary" onClick={() => void sendTest()}>
              Send a test
            </Button>
          </div>
          {status ? <p role="status">{status}</p> : null}
        </div>
      </Card>
    </section>
  );
}
