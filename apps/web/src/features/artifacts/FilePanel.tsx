import * as React from "react";
import { X } from "lucide-react";
import { FormattedMessage, useIntl } from "react-intl";
import type { Artifact, ArtifactPreview, ArtifactVersion } from "../../api/types";
import { Badge, Banner, Button, Tooltip } from "../../components/ui";
import { formatExplicitTimestamp } from "../../i18n";
import { useUgglaApp } from "../../state/sessionStore";
import { describeError, formatSize } from "./fileUtils";

export interface FilePanelProps {
  readonly botId: string;
  readonly file: Artifact;
  readonly onClose: () => void;
  /** Called after an earlier version is put back, so a list can refresh. */
  readonly onRestored?: () => void;
  /** The heading element's id, for a dialog that is named by it. */
  readonly titleId?: string;
}

/** One file, opened: its text or picture, a download, and earlier versions that can be put back. */
export function FilePanel({
  botId,
  file,
  onClose,
  onRestored,
  titleId,
}: FilePanelProps): React.ReactElement {
  const { api, timeZone } = useUgglaApp();
  const intl = useIntl();
  const [preview, setPreview] = React.useState<ArtifactPreview | null>(null);
  const [versions, setVersions] = React.useState<readonly ArtifactVersion[]>([]);
  const [error, setError] = React.useState<string | null>(null);
  const [reload, setReload] = React.useState(0);

  const path = file.path;
  const previewable = file.previewable && file.kind !== "image";
  React.useEffect(() => {
    setPreview(null);
    setVersions([]);
    let stopped = false;
    if (previewable) {
      api
        .previewArtifact(botId, path)
        .then((next) => {
          if (!stopped) {
            setPreview(next);
          }
        })
        .catch((err: unknown) => {
          if (!stopped) {
            setError(describeError(err));
          }
        });
    }
    api
      .artifactHistory(botId, path)
      .then((next) => {
        if (!stopped) {
          setVersions(next);
        }
      })
      .catch(() => {
        // No earlier versions on this server.
      });
    return () => {
      stopped = true;
    };
  }, [api, botId, path, previewable, reload]);

  const restore = (versionId: string): void => {
    api
      .restoreArtifactVersion(botId, versionId)
      .then(() => {
        setReload((n) => n + 1);
        onRestored?.();
      })
      .catch((err: unknown) => {
        setError(describeError(err));
      });
  };

  return (
    <div className="file-panel__body">
      <div className="file-panel__head">
        <h2 id={titleId}>{file.name}</h2>
        <Tooltip content={intl.formatMessage({ id: "files.close", defaultMessage: "Close" })}>
          <Button
            size="sm"
            variant="ghost"
            aria-label={intl.formatMessage({ id: "files.close", defaultMessage: "Close" })}
            onClick={onClose}
          >
            <X size={16} aria-hidden="true" />
          </Button>
        </Tooltip>
      </div>
      {error !== null ? (
        <Banner variant="danger" role="alert">
          {error}
        </Banner>
      ) : null}
      <div className="work-card__meta">
        {formatSize(file.size)} · {formatExplicitTimestamp(file.modified_at, timeZone)}
      </div>
      <div>
        <Button asChild size="sm" variant="secondary">
          <a href={api.artifactDownloadUrl(botId, path)} download={file.name}>
            <FormattedMessage id="files.download" defaultMessage="Download" />
          </a>
        </Button>
      </div>
      {preview !== null ? (
        <>
          <pre className="file-panel__preview">{preview.text}</pre>
          {preview.truncated ? (
            <Badge variant="neutral">
              <FormattedMessage
                id="files.truncated"
                defaultMessage="Only the start is shown. Download the file for the rest."
              />
            </Badge>
          ) : null}
        </>
      ) : null}
      {file.kind === "image" ? (
        <img
          src={api.artifactDownloadUrl(botId, path)}
          alt={intl.formatMessage(
            { id: "files.imageAlt", defaultMessage: "Preview of {name}" },
            { name: file.name },
          )}
          className="files__image"
        />
      ) : null}
      {versions.length > 0 ? (
        <section className="stack" aria-label="Versions">
          <h3>
            <FormattedMessage id="files.versions" defaultMessage="Earlier versions" />
          </h3>
          <ul className="timeline">
            {versions.map((v) => (
              <li key={v.id}>
                <span>
                  {formatExplicitTimestamp(v.saved_at, timeZone)} ·{" "}
                  {v.existed ? (
                    formatSize(v.size)
                  ) : (
                    <FormattedMessage id="files.created" defaultMessage="Before the file existed" />
                  )}
                </span>
                <Button
                  size="sm"
                  variant="secondary"
                  onClick={() => {
                    restore(v.id);
                  }}
                >
                  <FormattedMessage id="files.restore" defaultMessage="Restore" />
                </Button>
              </li>
            ))}
          </ul>
        </section>
      ) : null}
    </div>
  );
}
