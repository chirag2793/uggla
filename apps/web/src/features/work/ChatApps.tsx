import * as React from "react";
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
import { formatExplicitTimestamp } from "../../i18n";
import { useUgglaApp } from "../../state/sessionStore";

const NAMES: Readonly<Record<ChatAppService, string>> = {
  telegram: "Telegram",
  slack: "Slack",
  discord: "Discord",
};

/** How often the page looks whether the code has arrived. */
const PAIRING_POLL_MS = 3_000;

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
  const { api, timeZone } = useUgglaApp();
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

  return (
    <details className="chat-app" data-testid={`chat-app-${view.service}`}>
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
              <FormattedMessage id="chatApps.waiting" defaultMessage="Waiting for your code" />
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
        {on !== null && !on.paired ? (
          on.code !== null && on.code_until !== null ? (
            <p role="status">
              <FormattedMessage
                id="chatApps.sendCode"
                defaultMessage="Send {code} to {account} in {service}, from your own account. It works until {when}."
                values={{
                  code: <code className="chat-app__code">{on.code}</code>,
                  account: on.account,
                  service,
                  when: formatExplicitTimestamp(on.code_until, timeZone),
                }}
              />
            </p>
          ) : (
            <p role="status">
              <FormattedMessage
                id="chatApps.codeOver"
                defaultMessage="The code has expired. Make a new one."
              />
            </p>
          )
        ) : null}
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
            {on === null ? (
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
