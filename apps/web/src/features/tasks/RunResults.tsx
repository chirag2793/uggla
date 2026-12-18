import * as React from "react";
import type { ReactElement } from "react";
import { Globe } from "lucide-react";
import { FormattedMessage, useIntl } from "react-intl";
import {
  GlassDialog,
  GlassDialogContent,
  GlassDialogTitle,
} from "@/components/glassyui/glass-dialog";
import type { ActivityStep, Artifact } from "../../api/types";
import { AppLink, Banner } from "../../components/ui";
import { useUgglaApp } from "../../state/sessionStore";
import { FilePanel } from "../artifacts/FilePanel";
import { KIND_ICONS, kindOfName } from "../artifacts/fileUtils";

/** What a finished run made, taken from what its steps did. */
export interface RunResult {
  readonly kind: "file" | "page";
  /** The file's path in the bot's workspace, or the page's slug. */
  readonly label: string;
}

/** Tools that leave a file in the bot's workspace, and the argument that names it. */
const FILE_TOOLS: Readonly<Record<string, string>> = {
  write_file: "path",
  edit_file: "path",
  download_file: "path",
  docx_tracked_edit: "path",
};

function argsOf(step: ActivityStep): Record<string, unknown> {
  try {
    const parsed: unknown = JSON.parse(step.args_redacted ?? "");
    return typeof parsed === "object" && parsed !== null ? (parsed as Record<string, unknown>) : {};
  } catch {
    return {};
  }
}

/**
 * The files and pages a run made, once each, in the order it made them. Only steps that finished
 * count: a write that failed or was stopped made nothing, and is not listed as if it had.
 */
export function resultsOf(steps: readonly ActivityStep[]): readonly RunResult[] {
  const seen = new Set<string>();
  const results: RunResult[] = [];
  for (const step of steps) {
    if (step.kind !== "tool" || step.status !== "completed" || step.tool === undefined) {
      continue;
    }
    const args = argsOf(step);
    const fileArg = FILE_TOOLS[step.tool];
    const label =
      fileArg !== undefined
        ? args[fileArg]
        : step.tool === "publish_page"
          ? args["slug"]
          : undefined;
    if (typeof label !== "string" || label.trim() === "") {
      continue;
    }
    const kind = step.tool === "publish_page" ? "page" : "file";
    const key = `${kind}:${label}`;
    if (!seen.has(key)) {
      seen.add(key);
      results.push({ kind, label: label.trim() });
    }
  }
  return results;
}

/** A tool writes a path as the bot saw it. The Files list names it from the workspace root. */
function workspacePath(label: string): string {
  return label
    .replace(/^\.\//, "")
    .replace(/^\/?workspace\//, "")
    .replace(/^\//, "");
}

/** A file a run made, opened beside the conversation: the same panel as the Files page. */
function ResultDrawer({
  botId,
  label,
  onClose,
}: {
  readonly botId: string;
  readonly label: string;
  readonly onClose: () => void;
}): ReactElement {
  const { api } = useUgglaApp();
  const intl = useIntl();
  const [file, setFile] = React.useState<Artifact | null | "missing">(null);

  React.useEffect(() => {
    let stopped = false;
    const want = workspacePath(label);
    api
      .listArtifacts(botId)
      .then((list) => {
        if (!stopped) {
          setFile(list.find((a) => a.path === want || a.path === label) ?? "missing");
        }
      })
      .catch(() => {
        if (!stopped) {
          setFile("missing");
        }
      });
    return () => {
      stopped = true;
    };
  }, [api, botId, label]);

  return (
    <GlassDialog
      open
      onOpenChange={(open) => {
        if (!open) {
          onClose();
        }
      }}
    >
      <GlassDialogContent
        className="file-drawer"
        aria-labelledby="result-drawer-title"
        aria-describedby={undefined}
        closeLabel={intl.formatMessage({
          id: "ui.confirmDialog.close",
          defaultMessage: "Close dialog",
        })}
      >
        {file === null ? (
          <GlassDialogTitle className="sr-only" id="result-drawer-title">
            {label}
          </GlassDialogTitle>
        ) : file === "missing" ? (
          <>
            <GlassDialogTitle className="file-panel__title" id="result-drawer-title">
              {label}
            </GlassDialogTitle>
            <Banner variant="info" role="status">
              <FormattedMessage
                id="results.notListed"
                defaultMessage="This file is not in the list yet. Open Files to look for it."
              />
            </Banner>
          </>
        ) : (
          <FilePanel botId={botId} file={file} onClose={onClose} titleId="result-drawer-title" />
        )}
      </GlassDialogContent>
    </GlassDialog>
  );
}

/** What the run made, shown under its reply as cards so the outcome is easy to find. Names are
 *  shown as text. With a bot, a file opens in a panel beside the chat; links go to the Files and
 *  Pages screens. */
export function RunResults({
  results,
  botId,
}: {
  readonly results: readonly RunResult[];
  readonly botId?: string | undefined;
}): ReactElement | null {
  const [open, setOpen] = React.useState<string | null>(null);
  if (results.length === 0) {
    return null;
  }
  return (
    <section className="run-results" data-testid="run-results">
      <h3 className="run-results__title">
        <FormattedMessage id="results.title" defaultMessage="Made in this run" />
      </h3>
      <ul className="run-results__list">
        {results.map((result) => {
          const Icon = result.kind === "page" ? Globe : KIND_ICONS[kindOfName(result.label)];
          const card = (
            <>
              <span className="file-card__icon" aria-hidden="true">
                <Icon size={18} />
              </span>
              <span className="run-results__name">{result.label}</span>
            </>
          );
          return (
            <li key={`${result.kind}:${result.label}`} className="run-results__item">
              {botId !== undefined && result.kind === "file" ? (
                <button
                  type="button"
                  className="run-results__card"
                  onClick={() => {
                    setOpen(result.label);
                  }}
                >
                  {card}
                </button>
              ) : (
                <span className="run-results__card run-results__card--static">{card}</span>
              )}
              <AppLink to={result.kind === "page" ? "/pages" : "/files"}>
                {result.kind === "page" ? (
                  <FormattedMessage id="results.openPages" defaultMessage="Open in Pages" />
                ) : (
                  <FormattedMessage id="results.openFiles" defaultMessage="Open in Files" />
                )}
              </AppLink>
            </li>
          );
        })}
      </ul>
      {botId !== undefined && open !== null ? (
        <ResultDrawer
          botId={botId}
          label={open}
          onClose={() => {
            setOpen(null);
          }}
        />
      ) : null}
    </section>
  );
}
