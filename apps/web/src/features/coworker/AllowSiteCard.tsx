import * as React from "react";
import { Button } from "../../components/ui";
import { useUgglaApp } from "../../state/sessionStore";

const BLOCKED = /Blocked by Uggla's network filter: ([a-z0-9.-]+) \(([^)]*)\)/i;

const TUNNEL_DENIED = /CONNECT tunnel failed, response 403|X-Uggla-Egress-Denied/i;
const URL_HOST = /https?:\/\/([a-z0-9.-]+\.[a-z]{2,})/i;

/**
 * Reads a blocked-site note out of a step's result: the host and whether a site rule caused it.
 * Plain HTTP shows Uggla's 403 text; HTTPS through the proxy only shows a refused tunnel, so the
 * host then comes from the step's arguments.
 */
export function parseBlockedSite(
  text: string | null | undefined,
  args?: string | null,
): {
  host: string;
  byRule: boolean;
} | null {
  const m = BLOCKED.exec(text ?? "");
  if (m?.[1]) {
    return { host: m[1].toLowerCase(), byRule: (m[2] ?? "").includes("site list") };
  }
  if (TUNNEL_DENIED.test(text ?? "")) {
    const host = URL_HOST.exec(args ?? "")?.[1] ?? URL_HOST.exec(text ?? "")?.[1];
    if (host) return { host: host.toLowerCase(), byRule: true };
  }
  return null;
}

/** Shown on a step that hit the network filter: lets the person allow the site for this bot. */
export function AllowSiteCard({
  botId,
  host,
  byRule,
}: {
  readonly botId: string;
  readonly host: string;
  readonly byRule: boolean;
}): React.ReactElement {
  const { api } = useUgglaApp();
  const [state, setState] = React.useState<"idle" | "busy" | "done">("idle");
  const [note, setNote] = React.useState<string | null>(null);
  return (
    <div className="allow-site-card" data-testid="allow-site-card" role="group">
      <strong>Blocked site: {host}</strong>{" "}
      {byRule
        ? "This bot's site list blocks it."
        : "It resolved to a private or fake-IP address, which Uggla never allows."}{" "}
      {byRule && state !== "done" ? (
        <Button
          size="sm"
          variant="primary"
          disabled={state === "busy"}
          onClick={() => {
            setState("busy");
            api
              .allowSite(botId, host)
              .then((res) => {
                setState(res.changed ? "done" : "idle");
                setNote(
                  res.changed
                    ? "Allowed " + (res.suffix ?? host) + " for this bot. Ask it to try again."
                    : (res.reason ?? "Nothing changed."),
                );
              })
              .catch((err: unknown) => {
                setState("idle");
                setNote(err instanceof Error ? err.message : "Could not allow the site.");
              });
          }}
        >
          Allow {host}
        </Button>
      ) : null}
      {note ? <span role="status"> {note}</span> : null}
    </div>
  );
}
