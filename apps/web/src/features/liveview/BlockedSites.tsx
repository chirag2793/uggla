import * as React from "react";
import { FormattedMessage, useIntl } from "react-intl";
import { Badge, Banner, Button, Input } from "../../components/ui";
import type { BotEgressRuleRecord } from "../../api/types";
import { useUgglaApp } from "../../state/sessionStore";

/** Accepts a pasted URL or a bare host and returns the lowercase host, or null. */
export function toBlockableHost(raw: string): string | null {
  let text = raw.trim();
  if (text.length === 0) {
    return null;
  }
  text = text.replace(/^[a-z][a-z0-9+.-]*:\/\//i, "");
  text = (text.split(/[/?#]/)[0] ?? "").replace(/^[^@]*@/, "").replace(/:\d+$/, "");
  text = text.replace(/^\.+|\.+$/g, "").toLowerCase();
  const labels = text.split(".");
  return labels.every((label) => /^[a-z0-9-]+$/.test(label)) ? text : null;
}

export interface BlockedSitesProps {
  readonly botId: string;
}

/**
 * A bot's computer can reach any public site by default. This panel manages the block list.
 * Private, loopback and cloud-metadata addresses are always refused by the server and are not
 * listed here.
 */
export function BlockedSites({ botId }: BlockedSitesProps): React.ReactElement {
  const intl = useIntl();
  const { api } = useUgglaApp();
  const [rules, setRules] = React.useState<readonly BotEgressRuleRecord[] | null>(null);
  const [draft, setDraft] = React.useState("");
  const [error, setError] = React.useState<string | null>(null);
  const [busy, setBusy] = React.useState(false);
  const [allowDraft, setAllowDraft] = React.useState("");

  const reload = React.useCallback(async () => {
    try {
      setRules(await api.listBotEgressRules(botId));
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not load site rules");
    }
  }, [api, botId]);

  React.useEffect(() => {
    void reload();
  }, [reload]);

  const blocked = (rules ?? []).filter((r) => r.effect.toLowerCase() === "block");
  const allowed = (rules ?? []).filter((r) => r.effect.toLowerCase() === "allow");
  const limited = allowed.some((r) => r.limits_bot);
  const allowedList = allowed.map((r) => r.suffix).join(", ");

  const run = async (action: () => Promise<unknown>): Promise<void> => {
    setBusy(true);
    setError(null);
    try {
      await action();
      await reload();
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not update site rules");
    } finally {
      setBusy(false);
    }
  };

  const submit = (event: React.SyntheticEvent): void => {
    event.preventDefault();
    const host = toBlockableHost(draft);
    if (!host) {
      setError(
        intl.formatMessage({
          id: "egress.invalidSite",
          defaultMessage: "Enter a site such as example.com.",
        }),
      );
      return;
    }
    setDraft("");
    void run(() => api.upsertBotEgressRule(botId, { domain_suffix: host, effect: "block" }));
  };

  const removeButtons = allowed.map((r) => (
    <Button
      key={r.suffix}
      size="sm"
      variant="ghost"
      disabled={busy}
      onClick={() => void run(() => api.deleteBotEgressRule(botId, r.suffix))}
    >
      {intl.formatMessage(
        { id: "egress.removeAllow", defaultMessage: "Remove {site}" },
        { site: r.suffix },
      )}
    </Button>
  ));

  return (
    <section
      className="stack"
      aria-label={intl.formatMessage({ id: "egress.title", defaultMessage: "Site access" })}
    >
      <h3 style={{ margin: 0, fontSize: "var(--text-md)" }}>
        <FormattedMessage id="egress.title" defaultMessage="Site access" />
      </h3>
      {rules === null ? null : !limited ? (
        <>
          <p style={{ margin: 0 }}>
            <FormattedMessage
              id="egress.open"
              defaultMessage="All public sites are open to this bot, except the ones you block here."
            />
          </p>
          {allowed.length > 0 ? (
            <div>
              <FormattedMessage
                id="egress.alsoAllowed"
                defaultMessage="Sites you allowed: {sites}."
                values={{ sites: allowedList }}
              />
              {removeButtons}
            </div>
          ) : null}
        </>
      ) : (
        <Banner variant="warning" role="status">
          <FormattedMessage
            id="egress.allowListMode"
            defaultMessage="Only these sites are reachable: {sites}. Remove them to open the bot to every public site."
            values={{ sites: allowedList }}
          />
          {removeButtons}
        </Banner>
      )}
      <form className="cluster" onSubmit={submit}>
        <Input
          label={intl.formatMessage({
            id: "egress.blockInput",
            defaultMessage: "Site to block",
          })}
          value={draft}
          placeholder="example.com"
          onChange={(e) => {
            setDraft(e.target.value);
          }}
        />
        <Button type="submit" size="sm" disabled={busy || draft.trim().length === 0}>
          <FormattedMessage id="egress.block" defaultMessage="Block" />
        </Button>
      </form>
      <form
        className="cluster"
        onSubmit={(event) => {
          event.preventDefault();
          const host = toBlockableHost(allowDraft);
          if (!host) {
            setError("Enter a site such as example.com.");
            return;
          }
          setAllowDraft("");
          void run(() => api.upsertBotEgressRule(botId, { domain_suffix: host, effect: "allow" }));
        }}
      >
        <Input
          label="Site to allow"
          hint="Adding an allowed site limits the bot to its allowlist."
          value={allowDraft}
          placeholder="docs.example.com"
          onChange={(e) => {
            setAllowDraft(e.target.value);
          }}
        />
        <Button type="submit" size="sm" disabled={busy || allowDraft.trim().length === 0}>
          Allow
        </Button>
      </form>
      {error ? (
        <Banner variant="danger" role="alert">
          {error}
        </Banner>
      ) : null}
      <ul className="stack" style={{ listStyle: "none", margin: 0, padding: 0 }}>
        {blocked.map((r) => (
          <li key={r.suffix} className="cluster">
            <Badge variant="danger">
              <FormattedMessage id="egress.blockedBadge" defaultMessage="Blocked" />
            </Badge>
            <span>{r.suffix}</span>
            <Button
              size="sm"
              variant="ghost"
              disabled={busy}
              aria-label={intl.formatMessage(
                { id: "egress.unblockLabel", defaultMessage: "Unblock {site}" },
                { site: r.suffix },
              )}
              onClick={() => void run(() => api.deleteBotEgressRule(botId, r.suffix))}
            >
              <FormattedMessage id="egress.unblock" defaultMessage="Unblock" />
            </Button>
          </li>
        ))}
      </ul>
    </section>
  );
}
