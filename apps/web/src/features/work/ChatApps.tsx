import * as React from "react";
import { Check, Copy, Send } from "lucide-react";
import { FormattedMessage, useIntl } from "react-intl";
import {
  ApiError,
  type ChatAppService,
  type ChatAppView,
  type SaveChatAppReq,
} from "../../api/client";
import type { BotRecord } from "../../api/types";
import { startVisibleInterval } from "../../state/polling";
import {
  Badge,
  Banner,
  Button,
  Card,
  ConfirmDialog,
  Input,
  Select,
  Switch,
} from "../../components/ui";
import { useUgglaApp } from "../../state/sessionStore";

const NAMES: Readonly<Record<ChatAppService, string>> = {
  telegram: "Telegram",
  slack: "Slack",
  discord: "Discord",
};

/** How often the page looks whether the code has arrived. */
const PAIRING_POLL_MS = 3_000;

type ConnectedView = Extract<ChatAppView, { connected: true }>;

/** Minutes and seconds until `until`, and never less than nothing. */
function useTimeLeft(until: string): string {
  const [now, setNow] = React.useState(() => Date.now());
  React.useEffect(() => {
    const timer = window.setInterval(() => {
      setNow(Date.now());
    }, 1_000);
    return () => {
      window.clearInterval(timer);
    };
  }, []);
  const seconds = Math.max(0, Math.round((Date.parse(until) - now) / 1_000));
  return `${String(Math.floor(seconds / 60))}:${String(seconds % 60).padStart(2, "0")}`;
}

/** The step between saving the token and the first answer: the person has to send the code. */
function PairingSteps({
  view,
  code,
  until,
}: {
  readonly view: ConnectedView;
  readonly code: string;
  readonly until: string;
}): React.ReactElement {
  const service = NAMES[view.service];
  const left = useTimeLeft(until);
  const [copied, setCopied] = React.useState(false);
  const clipboard = (navigator as { clipboard?: Clipboard }).clipboard;
  const account = <strong key="account">@{view.account}</strong>;
  return (
    <div className="chat-app__pairing stack">
      <div className="chat-app__waiting">
        <span className="typing-dots" aria-hidden="true">
          <span />
          <span />
          <span />
        </span>
        <span role="status">
          <FormattedMessage
            id="chatApps.waitingFor"
            defaultMessage="Waiting for the code in {service}"
            values={{ service }}
          />
        </span>
        <span className="chat-app__left" role="timer">
          <FormattedMessage
            id="chatApps.timeLeft"
            defaultMessage="{time} left"
            values={{ time: left }}
          />
        </span>
      </div>
      {view.service === "telegram" ? (
        <>
          <p>
            <FormattedMessage
              id="chatApps.openHow"
              defaultMessage="Open your bot and press Start there. That sends the code for you."
            />
          </p>
          <Button asChild className="chat-app__open">
            <a
              href={`https://t.me/${encodeURIComponent(view.account)}?start=${code}`}
              target="_blank"
              rel="noreferrer noopener"
            >
              <Send size={16} aria-hidden="true" />
              <FormattedMessage
                id="chatApps.open"
                defaultMessage="Open {service}"
                values={{ service }}
              />
            </a>
          </Button>
          <p className="ui-field__hint">
            <FormattedMessage
              id="chatApps.sendYourself"
              defaultMessage="On another device, send this code to {account} as a message:"
              values={{ account }}
            />
          </p>
        </>
      ) : (
        <p>
          <FormattedMessage
            id="chatApps.answerWith"
            defaultMessage="{account} writes to you in {service}. Answer with this code:"
            values={{ account, service }}
          />
        </p>
      )}
      <div className="cluster">
        <code className="chat-app__code">{code}</code>
        {clipboard !== undefined ? (
          <Button
            variant="secondary"
            size="sm"
            onClick={() => {
              void clipboard.writeText(code).then(() => {
                setCopied(true);
              });
            }}
          >
            {copied ? (
              <Check size={16} aria-hidden="true" />
            ) : (
              <Copy size={16} aria-hidden="true" />
            )}
            {copied ? (
              <FormattedMessage id="chatApps.copied" defaultMessage="Copied" />
            ) : (
              <FormattedMessage id="chatApps.copy" defaultMessage="Copy code" />
            )}
          </Button>
        ) : null}
      </div>
      {view.missed === true ? (
        <Banner variant="warning" role="status">
          <FormattedMessage
            id="chatApps.missed"
            defaultMessage="Your bot got a message, but it was not the code. It answers nobody until the code arrives."
          />
        </Banner>
      ) : null}
    </div>
  );
}

function ChatApp({
  view,
  bots,
  onView,
}: {
  readonly view: ChatAppView;
  readonly bots: readonly BotRecord[];
  readonly onView: (next: ChatAppView) => void;
}): React.ReactElement {
  const intl = useIntl();
  const { api } = useUgglaApp();
  const on = view.connected ? view : null;
  const [token, setToken] = React.useState("");
  const [person, setPerson] = React.useState(on?.person ?? "");
  const [botId, setBotId] = React.useState(on?.bot_id ?? bots[0]?.id ?? "");
  const [approvals, setApprovals] = React.useState(on?.approvals ?? false);
  const [notifications, setNotifications] = React.useState(on?.notifications ?? true);
  const [busy, setBusy] = React.useState(false);
  const [error, setError] = React.useState<string | null>(null);
  const [removing, setRemoving] = React.useState(false);
  const service = NAMES[view.service];
  const waiting = on !== null && !on.paired;
  // Somebody who comes back to a half-finished connection sees it at once.
  const [startsOpen] = React.useState(waiting);
  const needsPerson = view.service !== "telegram";

  const act = async (work: () => Promise<ChatAppView>): Promise<void> => {
    setBusy(true);
    setError(null);
    try {
      onView(await work());
      setToken("");
    } catch (err) {
      setError(
        err instanceof ApiError
          ? err.message
          : intl.formatMessage({ id: "error.genericDescription" }),
      );
    } finally {
      setBusy(false);
      setRemoving(false);
    }
  };

  const request = (again: boolean): SaveChatAppReq => ({
    ...(token.trim() === "" ? {} : { token: token.trim() }),
    ...(needsPerson ? { person: person.trim() } : {}),
    ...(on?.api_url == null ? {} : { api_url: on.api_url }),
    bot_id: botId,
    approvals,
    notifications,
    pair_again: again,
  });

  const ready =
    botId !== "" && (on !== null || token.trim() !== "") && (!needsPerson || person.trim() !== "");

  const fields = (
    <>
      {on === null ? (
        <p className="ui-field__hint">
          {view.service === "telegram" ? (
            <FormattedMessage
              id="chatApps.telegramHow"
              defaultMessage="Make a bot with @BotFather in Telegram and paste its token."
            />
          ) : view.service === "slack" ? (
            <FormattedMessage
              id="chatApps.slackHow"
              defaultMessage="Make a Slack app with the bot scopes chat:write, im:write and im:history, allow messages in its App Home, install it, and paste the token that starts with xoxb."
            />
          ) : (
            <FormattedMessage
              id="chatApps.discordHow"
              defaultMessage="Make an app with a bot in Discord's developer portal, add it to a server you are in, and paste the bot token."
            />
          )}
        </p>
      ) : null}
      <Input
        label={intl.formatMessage({ id: "chatApps.token", defaultMessage: "Bot token" })}
        type="password"
        autoComplete="off"
        value={token}
        {...(on === null
          ? {}
          : {
              hint: intl.formatMessage({
                id: "chatApps.tokenKept",
                defaultMessage: "Leave empty to keep the saved one.",
              }),
            })}
        onChange={(e) => {
          setToken(e.target.value);
        }}
      />
      {needsPerson ? (
        <Input
          label={intl.formatMessage(
            { id: "chatApps.person", defaultMessage: "Your member id in {service}" },
            { service },
          )}
          value={person}
          onChange={(e) => {
            setPerson(e.target.value);
          }}
        />
      ) : null}
      <Select
        label={intl.formatMessage({
          id: "chatApps.bot",
          defaultMessage: "Bot you talk to first",
        })}
        options={bots.map((b) => ({ value: b.id, label: b.name }))}
        value={botId}
        onValueChange={setBotId}
      />
      <Switch
        label={intl.formatMessage({
          id: "chatApps.approvals",
          defaultMessage: "Approve actions from this chat",
        })}
        checked={approvals}
        onCheckedChange={setApprovals}
      />
      <p className="ui-field__hint">
        <FormattedMessage
          id="chatApps.approvalsAbout"
          defaultMessage="One action at a time. Spending, secrets and deleting are still approved only here. Whoever holds your unlocked phone can approve the rest."
        />
      </p>
      <Switch
        label={intl.formatMessage({
          id: "chatApps.notifications",
          defaultMessage: "Send notifications there",
        })}
        checked={notifications}
        onCheckedChange={setNotifications}
      />
      <div className="cluster">
        <Button
          disabled={!ready || busy}
          onClick={() => void act(() => api.saveChatApp(view.service, request(false)))}
        >
          {on === null && busy ? (
            <FormattedMessage id="chatApps.connecting" defaultMessage="Connecting…" />
          ) : on === null ? (
            <FormattedMessage id="chatApps.connect" defaultMessage="Connect" />
          ) : (
            <FormattedMessage id="chatApps.save" defaultMessage="Save" />
          )}
        </Button>
        {on !== null ? (
          <>
            <Button
              variant="secondary"
              disabled={!ready || busy}
              onClick={() => void act(() => api.saveChatApp(view.service, request(true)))}
            >
              <FormattedMessage id="chatApps.newCode" defaultMessage="Pair again" />
            </Button>
            <Button
              variant="ghost"
              disabled={busy}
              onClick={() => {
                setRemoving(true);
              }}
            >
              <FormattedMessage id="chatApps.remove" defaultMessage="Disconnect" />
            </Button>
          </>
        ) : null}
      </div>
    </>
  );

  return (
    <details className="chat-app" open={startsOpen} data-testid={`chat-app-${view.service}`}>
      <summary>
        <span className="cluster">
          <strong>{service}</strong>
          {on === null ? (
            <Badge variant="neutral">
              <FormattedMessage id="chatApps.off" defaultMessage="Not connected" />
            </Badge>
          ) : on.paired ? (
            <Badge variant="success">
              <FormattedMessage id="chatApps.paired" defaultMessage="Paired" />
            </Badge>
          ) : (
            <Badge variant="warning">
              <FormattedMessage id="chatApps.waiting" defaultMessage="Not finished yet" />
            </Badge>
          )}
        </span>
      </summary>
      <div className="stack mt-2">
        {error !== null ? (
          <Banner variant="danger" role="alert">
            {error}
          </Banner>
        ) : null}
        {on?.trouble != null ? <Banner variant="warning">{on.trouble}</Banner> : null}
        {on === null ? null : on.paired ? (
          <p className="chat-app__done" role="status">
            <Check size={16} aria-hidden="true" />
            <span>
              <FormattedMessage
                id="chatApps.done"
                defaultMessage="Connected. Write to {account} in {service} to talk to your bot."
                values={{ account: <strong key="account">@{on.account}</strong>, service }}
              />
            </span>
          </p>
        ) : on.code !== null && on.code_until !== null ? (
          <PairingSteps key={on.code} view={on} code={on.code} until={on.code_until} />
        ) : (
          <div className="cluster">
            <p role="status">
              <FormattedMessage id="chatApps.codeOver" defaultMessage="The code has expired." />
            </p>
            <Button
              disabled={!ready || busy}
              onClick={() => void act(() => api.saveChatApp(view.service, request(true)))}
            >
              <FormattedMessage id="chatApps.freshCode" defaultMessage="Make a new code" />
            </Button>
          </div>
        )}
        {waiting ? (
          <details>
            <summary>
              <FormattedMessage id="chatApps.settings" defaultMessage="Change the settings" />
            </summary>
            <div className="stack mt-2">{fields}</div>
          </details>
        ) : (
          fields
        )}
      </div>
      <ConfirmDialog
        open={removing}
        onOpenChange={setRemoving}
        title={intl.formatMessage(
          { id: "chatApps.removeTitle", defaultMessage: "Disconnect {service}?" },
          { service },
        )}
        description={intl.formatMessage({
          id: "chatApps.removeAbout",
          defaultMessage: "Uggla forgets the token and stops reading the chat.",
        })}
        confirmLabel={intl.formatMessage({
          id: "chatApps.remove",
          defaultMessage: "Disconnect",
        })}
        cancelLabel={intl.formatMessage({ id: "common.cancel", defaultMessage: "Cancel" })}
        confirmVariant="danger"
        isConfirming={busy}
        onConfirm={() =>
          act(async () => {
            await api.removeChatApp(view.service);
            return { service: view.service, connected: false };
          })
        }
      />
    </details>
  );
}

/** Telegram, Slack and Discord: talk to a bot and approve what it does from a phone. */
export function ChatApps(): React.ReactElement | null {
  const intl = useIntl();
  const { api } = useUgglaApp();
  const [apps, setApps] = React.useState<readonly ChatAppView[] | null>(null);
  const [bots, setBots] = React.useState<readonly BotRecord[]>([]);

  const load = React.useCallback(async (): Promise<boolean> => {
    try {
      const [found, names] = await Promise.all([api.listChatApps(), api.listBots()]);
      setBots(names);
      setApps(found);
      return true;
    } catch {
      // A hosted server has no chat apps; the card is left out there.
      return false;
    }
  }, [api]);

  React.useEffect(() => {
    void load();
  }, [load]);

  const pairing = apps?.some((a) => a.connected && !a.paired && a.code !== null) ?? false;
  React.useEffect(() => {
    if (!pairing) return;
    return startVisibleInterval(load, PAIRING_POLL_MS, true);
  }, [pairing, load]);

  if (apps === null) return null;
  return (
    <Card
      as="section"
      title={intl.formatMessage({ id: "chatApps.title", defaultMessage: "Chat apps" })}
    >
      <div className="stack">
        <p>
          <FormattedMessage
            id="chatApps.about"
            defaultMessage="Talk to a bot and approve its actions from your phone. What you and the bot write there also passes through that service."
          />
        </p>
        {apps.map((view) => (
          <ChatApp
            key={view.service}
            view={view}
            bots={bots}
            onView={(next) => {
              setApps((all) => all?.map((a) => (a.service === next.service ? next : a)) ?? null);
            }}
          />
        ))}
      </div>
    </Card>
  );
}
