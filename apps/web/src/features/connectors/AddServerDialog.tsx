import * as React from "react";
import * as DialogPrimitive from "@radix-ui/react-dialog";
import { useMutation } from "@tanstack/react-query";
import { FormattedMessage, useIntl } from "react-intl";
import type { McpServerView } from "../../api/types";
import { Banner, Button, Input } from "../../components/ui";
import { useUgglaApp } from "../../state/sessionStore";

const MAX_NAME_CHARS = 40;

export interface AddServerDialogProps {
  readonly onClose: () => void;
  readonly onAdded: (server: McpServerView, name: string) => void;
}

/** Adds an MCP server by URL (spec 015 US2). */
export function AddServerDialog({ onClose, onAdded }: AddServerDialogProps): React.ReactElement {
  const { api } = useUgglaApp();
  const intl = useIntl();
  const [name, setName] = React.useState("");
  const [url, setUrl] = React.useState("");
  const [token, setToken] = React.useState("");

  const add = useMutation({
    mutationFn: () =>
      api.addMcpServer({
        name: name.trim(),
        url: url.trim(),
        ...(token.trim() ? { token: token.trim() } : {}),
      }),
    onSuccess: (server) => {
      onAdded(server, name.trim());
    },
  });
  // Counted as the server counts, and never cut short behind the person's back.
  const length = Array.from(name.trim()).length;
  const tooLong = length > MAX_NAME_CHARS;
  const ready = length > 0 && !tooLong && url.trim().length > 0 && !add.isPending;

  return (
    <DialogPrimitive.Root
      open
      onOpenChange={(next) => {
        if (!next) {
          onClose();
        }
      }}
    >
      <DialogPrimitive.Portal>
        <DialogPrimitive.Overlay className="ui-dialog-overlay" />
        <DialogPrimitive.Content className="ui-dialog-content connector-dialog">
          <DialogPrimitive.Title className="ui-dialog-title">
            <FormattedMessage id="connectors.addServer" defaultMessage="Add your own server" />
          </DialogPrimitive.Title>
          <DialogPrimitive.Description className="connector-dialog__desc">
            <FormattedMessage
              id="connectors.addServerHint"
              defaultMessage="An MCP server at a public https:// address. Uggla cannot vouch for it: every change it makes waits for your approval."
            />
          </DialogPrimitive.Description>
          <form
            className="stack"
            onSubmit={(e) => {
              e.preventDefault();
              if (ready) {
                add.mutate();
              }
            }}
          >
            <Input
              label={intl.formatMessage({ id: "connectors.serverName", defaultMessage: "Name" })}
              value={name}
              hint={intl.formatMessage(
                {
                  id: "connectors.serverNameCount",
                  defaultMessage: "{length, number} of {max, number} characters",
                },
                { length, max: MAX_NAME_CHARS },
              )}
              {...(tooLong
                ? {
                    error: intl.formatMessage(
                      {
                        id: "connectors.serverNameTooLong",
                        defaultMessage: "Use at most {max, number} characters.",
                      },
                      { max: MAX_NAME_CHARS },
                    ),
                  }
                : {})}
              onChange={(e) => {
                setName(e.target.value);
              }}
            />
            <Input
              label={intl.formatMessage({
                id: "connectors.serverUrl",
                defaultMessage: "Server URL",
              })}
              type="url"
              value={url}
              placeholder="https://example.com/mcp"
              onChange={(e) => {
                setUrl(e.target.value);
              }}
            />
            <Input
              label={intl.formatMessage({
                id: "connectors.serverToken",
                defaultMessage: "Access token (if required)",
              })}
              type="password"
              autoComplete="off"
              value={token}
              onChange={(e) => {
                setToken(e.target.value);
              }}
            />
            {add.error ? (
              <Banner variant="danger" role="alert">
                {add.error instanceof Error ? add.error.message : String(add.error)}
              </Banner>
            ) : null}
            <div className="cluster">
              <Button type="submit" variant="primary" disabled={!ready}>
                <FormattedMessage id="connectors.addServerSubmit" defaultMessage="Add server" />
              </Button>
              <Button type="button" variant="ghost" onClick={onClose}>
                <FormattedMessage id="connectors.addServerCancel" defaultMessage="Cancel" />
              </Button>
            </div>
          </form>
        </DialogPrimitive.Content>
      </DialogPrimitive.Portal>
    </DialogPrimitive.Root>
  );
}
