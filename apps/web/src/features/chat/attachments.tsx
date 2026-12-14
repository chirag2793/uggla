import type * as React from "react";
import { Tooltip } from "../../components/ui";
import { FileText, LoaderCircle, TriangleAlert, X } from "lucide-react";
import { FormattedMessage, useIntl } from "react-intl";

/**
 * The line a sent message carries for each attached file. The bot reads it to find the file in
 * its workspace; the chat shows it as a card instead of the text. Fixed English, so it can be
 * read back whatever language the app is in.
 */
const NOTE = /^\[Attached file: (.+)\]$/;

export function attachmentNote(name: string): string {
  return `[Attached file: ${name}]`;
}

/** Splits a message into its text and the files attached to it. */
export function splitAttachments(content: string): {
  readonly text: string;
  readonly files: readonly string[];
} {
  const files: string[] = [];
  const kept: string[] = [];
  for (const line of content.split("\n")) {
    const match = NOTE.exec(line.trim());
    if (match?.[1]) {
      files.push(match[1]);
    } else {
      kept.push(line);
    }
  }
  return { text: kept.join("\n").trim(), files };
}

export function formatBytes(bytes: number): string {
  if (bytes < 1024) {
    return `${String(bytes)} B`;
  }
  if (bytes < 1024 * 1024) {
    return `${String(Math.round(bytes / 1024))} kB`;
  }
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

export interface PendingAttachment {
  /** Stable while the card is shown. */
  readonly key: string;
  readonly name: string;
  readonly size: number;
  /** An object URL for an image, shown as a thumbnail; revoked when the card goes. */
  readonly previewUrl: string | null;
  readonly status: "uploading" | "ready" | "error";
  /** The name it was saved under in the bot's workspace, once uploaded. */
  readonly savedName?: string;
  readonly error?: string;
}

/** The files waiting to go with the next message, as cards above the text box. */
export function ComposerAttachments({
  items,
  onRemove,
}: {
  readonly items: readonly PendingAttachment[];
  readonly onRemove: (key: string) => void;
}): React.ReactElement | null {
  const intl = useIntl();
  if (items.length === 0) {
    return null;
  }
  return (
    <ul
      className="attachments"
      aria-label={intl.formatMessage({
        id: "chat.attachmentsLabel",
        defaultMessage: "Attached files",
      })}
    >
      {items.map((item) => (
        <li key={item.key} className="attachment" data-status={item.status}>
          {item.previewUrl ? (
            <img className="attachment__thumb" src={item.previewUrl} alt="" />
          ) : (
            <span className="attachment__icon" aria-hidden="true">
              <FileText size={20} />
            </span>
          )}
          <span className="attachment__text">
            <span className="attachment__name" title={item.name}>
              {item.name}
            </span>
            <span className="attachment__size">
              {item.status === "uploading" ? (
                <>
                  <LoaderCircle size={12} aria-hidden="true" className="tool-line__spin" />{" "}
                  <FormattedMessage id="chat.attachmentUploading" defaultMessage="Uploading…" />
                </>
              ) : item.status === "error" ? (
                <>
                  <TriangleAlert size={12} aria-hidden="true" /> {item.error}
                </>
              ) : (
                formatBytes(item.size)
              )}
            </span>
          </span>
          <Tooltip
            content={intl.formatMessage(
              { id: "chat.attachmentRemove", defaultMessage: "Remove {fileName}" },
              { fileName: item.name },
            )}
          >
            <button
              type="button"
              className="attachment__remove"
              aria-label={intl.formatMessage(
                { id: "chat.attachmentRemove", defaultMessage: "Remove {fileName}" },
                { fileName: item.name },
              )}
              onClick={() => {
                onRemove(item.key);
              }}
            >
              <X size={12} aria-hidden="true" />
            </button>
          </Tooltip>
        </li>
      ))}
    </ul>
  );
}

/** The files a sent message carried, as small cards under its text. */
export function SentAttachments({
  files,
}: {
  readonly files: readonly string[];
}): React.ReactElement | null {
  const intl = useIntl();
  if (files.length === 0) {
    return null;
  }
  return (
    <ul
      className="attachments attachments--sent"
      aria-label={intl.formatMessage({
        id: "chat.attachmentsLabel",
        defaultMessage: "Attached files",
      })}
    >
      {files.map((name, i) => (
        <li key={`${String(i)}-${name}`} className="attachment">
          <span className="attachment__icon" aria-hidden="true">
            <FileText size={20} />
          </span>
          <span className="attachment__text">
            <span className="attachment__name" title={name}>
              {name}
            </span>
          </span>
        </li>
      ))}
    </ul>
  );
}
