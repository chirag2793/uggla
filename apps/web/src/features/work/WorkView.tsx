import * as React from "react";
import type { ChannelSettings, NotificationView, WorkItemView } from "../../api/client";
import { Badge, Button, Card } from "../../components/ui";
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
    <div className="flex flex-col gap-4 p-4" data-testid="work-view">
      <h1>Work</h1>
      {failed ? <p role="alert">Could not load your work. Trying again shortly.</p> : null}
      <Card>
        <h2>Notifications {unread > 0 ? <Badge>{unread} new</Badge> : null}</h2>
        {!loaded && !failed ? <p>Loading...</p> : null}
        {loaded && notes.length === 0 ? (
          <p>Nothing yet. Bots tell you here when they finish or need you.</p>
        ) : null}
        <ul data-testid="notification-list">
          {notes.map((n) => (
            <li key={n.id} className={n.read ? "opacity-70" : ""}>
              <strong>
                {n.bot_name}: {n.title}
              </strong>{" "}
              <span>{new Date(n.created_at).toLocaleString()}</span>
              <p>{n.message}</p>
              <small>Sent to: {n.delivered.join(", ")}</small>{" "}
              {!n.read ? (
                <Button
                  variant="ghost"
                  onClick={() => void api.markNotificationRead(n.id).then(load)}
                >
                  Mark read
                </Button>
              ) : null}
            </li>
          ))}
        </ul>
      </Card>
      <Card>
        <h2>Tasks the bots own</h2>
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
                      <Button variant="ghost" onClick={() => void setItemStatus(w.id, "done")}>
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
      <Card>
        <h2>Where bots reach you</h2>
        <label className="flex flex-col">
          Slack incoming webhook URL
          <input
            className="ui-input"
            value={channels.slack_webhook_url ?? ""}
            onChange={(e) => {
              setChannels({ ...channels, slack_webhook_url: e.target.value });
            }}
            placeholder="https://hooks.slack.com/services/..."
          />
        </label>
        <div className="grid grid-cols-2 gap-2">
          {(["host", "port", "from", "to"] as const).map((field) => (
            <label key={field} className="flex flex-col">
              Email {field === "host" ? "SMTP host" : field}
              <input
                className="ui-input"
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
            </label>
          ))}
        </div>
        <div className="flex gap-2 pt-2">
          <Button onClick={() => void saveChannels()}>Save channels</Button>
          <Button variant="secondary" onClick={() => void sendTest()}>
            Send a test
          </Button>
        </div>
        {status ? <p role="status">{status}</p> : null}
      </Card>
    </div>
  );
}
