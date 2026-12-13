import * as React from "react";
import { AllowSiteCard, parseBlockedSite } from "../coworker/AllowSiteCard";
import { TaintBadge } from "../chat/TaintBadge";
import { isComputerTool, showStepTaint } from "../chat/taintSource";
import {
  ChevronRight,
  Circle,
  CircleCheck,
  CircleDot,
  CircleMinus,
  CircleX,
  LoaderCircle,
  ShieldAlert,
  Undo2,
  ShieldCheck,
} from "lucide-react";
import { defineMessages, FormattedMessage, useIntl } from "react-intl";
import type { ActivityStep } from "../../api/types";
import { SafeMarkdown } from "../../components/SafeMarkdown";
import { Badge, Button } from "../../components/ui";
import { useUgglaApp } from "../../state/sessionStore";
import { useAdvancedMode } from "../../state/interfaceMode";

/** Lets a question card send the person's answer as their next message. Provided by the chat. */
export const AnswerContext = React.createContext<((answer: string) => void) | null>(null);

const STEP_MESSAGES = defineMessages({
  askUser: { id: "activity.askUser", defaultMessage: "Asking you a question" },
  askUserDone: { id: "activity.askUserDone", defaultMessage: "Asked you a question" },
  upload: { id: "activity.upload", defaultMessage: "Sending a file out" },
  uploadDone: { id: "activity.uploadDone", defaultMessage: "Sent a file out" },
  command: { id: "activity.command", defaultMessage: "Running a command" },
  commandDone: { id: "activity.commandDone", defaultMessage: "Ran a command" },
  read: { id: "activity.read", defaultMessage: "Reviewing files" },
  readDone: { id: "activity.readDone", defaultMessage: "Reviewed files" },
  write: { id: "activity.write", defaultMessage: "Updating files" },
  writeDone: { id: "activity.writeDone", defaultMessage: "Updated files" },
  localList: { id: "activity.localList", defaultMessage: "Looking in your folder" },
  localListDone: { id: "activity.localListDone", defaultMessage: "Looked in your folder" },
  localRead: { id: "activity.localRead", defaultMessage: "Reading your files" },
  localReadDone: { id: "activity.localReadDone", defaultMessage: "Read your files" },
  localWrite: { id: "activity.localWrite", defaultMessage: "Changing your files" },
  localWriteDone: { id: "activity.localWriteDone", defaultMessage: "Changed your files" },
  localImport: {
    id: "activity.localImport",
    defaultMessage: "Copying a file of yours into its workspace",
  },
  localImportDone: {
    id: "activity.localImportDone",
    defaultMessage: "Copied a file of yours into its workspace",
  },
  localDelete: { id: "activity.localDelete", defaultMessage: "Deleting a file of yours" },
  localDeleteDone: { id: "activity.localDeleteDone", defaultMessage: "Deleted a file of yours" },
  search: { id: "activity.search", defaultMessage: "Searching the web" },
  searchDone: { id: "activity.searchDone", defaultMessage: "Searched the web" },
  remember: { id: "activity.remember", defaultMessage: "Saving to memory" },
  rememberDone: { id: "activity.rememberDone", defaultMessage: "Saved to memory" },
  plan: { id: "activity.plan", defaultMessage: "Updating its task list" },
  planDone: { id: "activity.planDone", defaultMessage: "Updated its task list" },
  listBots: { id: "activity.listBots", defaultMessage: "Looking at the team" },
  listBotsDone: { id: "activity.listBotsDone", defaultMessage: "Looked at the team" },
  delegate: { id: "activity.delegate", defaultMessage: "Handing work to another bot" },
  delegateDone: { id: "activity.delegateDone", defaultMessage: "Handed work to another bot" },
  messageBot: { id: "activity.messageBot", defaultMessage: "Messaging another bot" },
  messageBotDone: { id: "activity.messageBotDone", defaultMessage: "Messaged another bot" },
  createBot: { id: "activity.createBot", defaultMessage: "Creating a bot" },
  createBotDone: { id: "activity.createBotDone", defaultMessage: "Created a bot" },
  deleteBot: { id: "activity.deleteBot", defaultMessage: "Deleting a bot" },
  deleteBotDone: { id: "activity.deleteBotDone", defaultMessage: "Deleted a bot" },
  startTask: { id: "activity.startTask", defaultMessage: "Starting a background task" },
  startTaskDone: { id: "activity.startTaskDone", defaultMessage: "Started a background task" },
  connector: { id: "activity.connector", defaultMessage: "Using {app}" },
  connectorDone: { id: "activity.connectorDone", defaultMessage: "Used {app}" },
  tool: { id: "activity.tool", defaultMessage: "Using a tool" },
  toolDone: { id: "activity.toolDone", defaultMessage: "Used a tool" },
});

type StepMessage = keyof typeof STEP_MESSAGES;

const STEP_KEYS: Readonly<Record<string, StepMessage>> = {
  shell_exec: "command",
  read_file: "read",
  write_file: "write",
  local_files_list: "localList",
  local_files_read: "localRead",
  local_files_write: "localWrite",
  local_files_delete: "localDelete",
  local_files_import: "localImport",
  ask_user: "askUser",
  upload_file: "upload",
  local_files_export: "localWrite",
  web_search: "search",
  memory_remember: "remember",
  update_plan: "plan",
  list_bots: "listBots",
  delegate_to_bot: "delegate",
  message_bot: "messageBot",
  create_bot: "createBot",
  create_bots: "createBot",
  delete_bot: "deleteBot",
  start_background_task: "startTask",
};

/** A step's status as the server reports it. */
export type StepStatus = "pending" | "completed" | "failed" | "stopped";

/**
 * A plain sentence for a step, chosen from the tool's name, never from model text. While the
 * step runs it reads "Running a command"; once it has finished, "Ran a command".
 */
export function StepLabel({
  tool,
  status = "pending",
}: {
  readonly tool: string;
  readonly status?: StepStatus | undefined;
}): React.ReactElement {
  const done = status !== "pending";
  const connector = !(tool in STEP_KEYS) && tool.includes(":");
  const base: StepMessage = STEP_KEYS[tool] ?? (connector ? "connector" : "tool");
  const key = (done ? `${base}Done` : base) as StepMessage;
  return (
    <FormattedMessage
      {...STEP_MESSAGES[key]}
      values={connector ? { app: tool.slice(0, tool.indexOf(":")) } : {}}
    />
  );
}

/** "Failed" or "Stopped" beside a step that did not finish well; nothing otherwise. */
function StepOutcome({
  status,
}: {
  readonly status: StepStatus | undefined;
}): React.ReactElement | null {
  if (status === "failed") {
    return (
      <Badge variant="danger">
        <FormattedMessage id="activity.failed" defaultMessage="Failed" />
      </Badge>
    );
  }
  if (status === "stopped") {
    return (
      <Badge variant="neutral">
        <FormattedMessage id="activity.stopped" defaultMessage="Stopped" />
      </Badge>
    );
  }
  return null;
}

interface PlanRow {
  readonly text: string;
  readonly status: "pending" | "in_progress" | "done";
}

/** The items of an `update_plan` call, or null when the arguments are not a plan. */
interface Question {
  readonly question: string;
  readonly options: readonly string[];
}

/** The question an `ask_user` step carries, read from its arguments. */
function readQuestion(argsRedacted: string | undefined): Question | null {
  if (!argsRedacted) {
    return null;
  }
  try {
    const parsed = JSON.parse(argsRedacted) as { question?: unknown; options?: unknown };
    if (typeof parsed.question !== "string" || parsed.question.trim() === "") {
      return null;
    }
    const options = Array.isArray(parsed.options)
      ? (parsed.options as unknown[]).filter((o): o is string => typeof o === "string").slice(0, 6)
      : [];
    return { question: parsed.question.trim(), options };
  } catch {
    return null;
  }
}

/** A question from the bot, with its choices as buttons. A choice is sent as a normal message,
 *  and the person can always type a different answer in the box below. Shown as text, never as
 *  markup. */
function QuestionCard({ question }: { readonly question: Question }): React.ReactElement {
  const answer = React.useContext(AnswerContext);
  const [chosen, setChosen] = React.useState<string | null>(null);
  return (
    <div className="question-card" role="group" aria-label={question.question}>
      <p className="question-card__text">{question.question}</p>
      {question.options.length > 0 ? (
        <div className="question-card__options">
          {question.options.map((option) => (
            <Button
              key={option}
              size="sm"
              variant={chosen === option ? "primary" : "secondary"}
              disabled={chosen !== null || answer === null}
              onClick={() => {
                setChosen(option);
                answer?.(option);
              }}
            >
              {option}
            </Button>
          ))}
        </div>
      ) : null}
    </div>
  );
}

function readPlan(argsRedacted: string | undefined): readonly PlanRow[] | null {
  if (!argsRedacted) {
    return null;
  }
  try {
    const parsed = JSON.parse(argsRedacted) as { items?: unknown };
    if (!Array.isArray(parsed.items)) {
      return null;
    }
    const rows: PlanRow[] = [];
    for (const item of parsed.items as readonly Record<string, unknown>[]) {
      const status = item["status"];
      if (
        typeof item["text"] !== "string" ||
        (status !== "pending" && status !== "in_progress" && status !== "done")
      ) {
        return null;
      }
      rows.push({ text: item["text"], status });
    }
    return rows;
  } catch {
    return null;
  }
}

function PlanChecklist({ rows }: { readonly rows: readonly PlanRow[] }): React.ReactElement {
  return (
    <ul className="plan" aria-label="Task list">
      {rows.map((row, index) => (
        <li key={`${String(index)}-${row.text}`} className={`plan__item plan__item--${row.status}`}>
          {row.status === "done" ? (
            <CircleCheck size={14} aria-hidden="true" />
          ) : row.status === "in_progress" ? (
            <CircleDot size={14} aria-hidden="true" />
          ) : (
            <Circle size={14} aria-hidden="true" />
          )}{" "}
          <span>{row.text}</span>
        </li>
      ))}
    </ul>
  );
}

const UNDO_ID = /undo_id: ([0-9a-f-]{36})/;
/** Tools whose result carries an `undo_id`: writes in the bot's workspace and in shared folders. */
const UNDOABLE: ReadonlySet<string> = new Set([
  "write_file",
  "edit_file",
  "local_files_write",
  "local_files_delete",
  "local_files_export",
]);

/** Puts a file back as it was before the bot's write, instead of asking before every write. */
function UndoButton({
  botId,
  undoId,
}: {
  readonly botId: string;
  readonly undoId: string;
}): React.ReactElement {
  const { api } = useUgglaApp();
  const [state, setState] = React.useState<"idle" | "busy" | "done" | "failed">("idle");
  if (state === "done") {
    return (
      <span className="tool-line__status">
        <FormattedMessage id="chat.undone" defaultMessage="Undone" />
      </span>
    );
  }
  return (
    <>
      <Button
        variant="ghost"
        size="sm"
        disabled={state === "busy"}
        onClick={() => {
          setState("busy");
          api
            .undoWrite(botId, undoId)
            .then(() => {
              setState("done");
            })
            .catch(() => {
              setState("failed");
            });
        }}
      >
        <Undo2 size={14} aria-hidden="true" />
        <FormattedMessage id="chat.undo" defaultMessage="Undo" />
      </Button>
      {state === "failed" ? (
        <span role="alert" className="tool-line__status">
          <FormattedMessage id="chat.undoFailed" defaultMessage="Couldn't undo this write." />
        </span>
      ) : null}
    </>
  );
}

/**
 * A step that read outside content. The reply as a whole still carries the full badge, so each
 * step only needs a small mark, named for screen readers and on hover.
 */
function TaintMark(): React.ReactElement {
  const intl = useIntl();
  const label = intl.formatMessage({
    id: "approvals.taintedBadge",
    defaultMessage: "Untrusted content",
  });
  return (
    <span className="tool-line__taint" role="img" aria-label={label} title={label}>
      <ShieldAlert size={13} aria-hidden="true" />
    </span>
  );
}

/**
 * A step that ran inside the bot's own computer. Those never ask for approval, by design, so a
 * small mark says why nothing asked.
 */
function AutoApprovedMark(): React.ReactElement {
  const intl = useIntl();
  const label = intl.formatMessage({
    id: "chat.autoApproved",
    defaultMessage: "Auto-approved: runs only inside the bot's computer",
  });
  return (
    <span className="tool-line__auto" role="img" aria-label={label} title={label}>
      <ShieldCheck size={13} aria-hidden="true" />
    </span>
  );
}

/** One step in Simple mode: a tick or a spinner, what it was, and Undo for a file write. */
function SimpleStep({
  step,
  undo,
}: {
  readonly step: ActivityStep;
  readonly undo: React.ReactNode;
}): React.ReactElement {
  return (
    <div className="tool-line tool-line--simple" data-status={step.status}>
      <StepIcon status={step.status} />
      <span>
        <StepLabel tool={step.tool ?? ""} status={step.status} />
      </span>
      <StepOutcome status={step.status} />
      {isComputerTool(step.tool) ? <AutoApprovedMark /> : null}
      {showStepTaint(step) ? <TaintMark /> : null}
      {undo}
    </div>
  );
}

function StepIcon({ status }: { readonly status: StepStatus | undefined }): React.ReactElement {
  switch (status) {
    case "pending":
      return (
        <LoaderCircle size={14} aria-hidden="true" className="tool-line__icon tool-line__spin" />
      );
    case "failed":
      return <CircleX size={14} aria-hidden="true" className="tool-line__icon" />;
    case "stopped":
      return <CircleMinus size={14} aria-hidden="true" className="tool-line__icon" />;
    default:
      return <CircleCheck size={14} aria-hidden="true" className="tool-line__icon" />;
  }
}

type StepPart =
  | { readonly kind: "group"; readonly steps: readonly ActivityStep[] }
  | { readonly kind: "single"; readonly step: ActivityStep };

/** Tool steps in a row become one group; notes and task lists stand on their own. */
function groupSteps(steps: readonly ActivityStep[]): readonly StepPart[] {
  const parts: StepPart[] = [];
  let group: ActivityStep[] = [];
  const flush = (): void => {
    if (group.length > 0) {
      parts.push({ kind: "group", steps: group });
      group = [];
    }
  };
  for (const step of steps) {
    const isPlan = step.tool === "update_plan" && readPlan(step.args_redacted) !== null;
    const isQuestion = step.tool === "ask_user" && readQuestion(step.args_redacted) !== null;
    if (step.kind === "note" || isPlan || isQuestion) {
      flush();
      parts.push({ kind: "single", step });
    } else {
      group.push(step);
    }
  }
  flush();
  return parts;
}

/**
 * Several steps in a row, folded into one line: the kinds of work, how many, and whether any
 * read untrusted content. While it works, the line names the step under way.
 */
function StepGroup({
  steps,
  children,
}: {
  readonly steps: readonly ActivityStep[];
  readonly children: React.ReactNode;
}): React.ReactElement {
  const working = steps.find((step) => step.status === "pending");
  const failed = steps.filter((step) => step.status === "failed").length;
  const kinds = [...new Set(steps.map((step) => step.tool ?? ""))];
  const groupStatus: StepStatus = working ? "pending" : failed > 0 ? "failed" : "completed";
  return (
    <details className="tool-group" data-status={groupStatus}>
      <summary className="tool-line tool-line--simple">
        <StepIcon status={groupStatus} />
        <span className="tool-group__label">
          {working ? (
            <StepLabel tool={working.tool ?? ""} />
          ) : (
            kinds.map((tool, i) => (
              <React.Fragment key={tool}>
                {i > 0 ? " · " : null}
                <StepLabel tool={tool} status="completed" />
              </React.Fragment>
            ))
          )}
        </span>
        <span className="tool-group__count">
          <FormattedMessage
            id="activity.stepCount"
            defaultMessage="{count, plural, one {# step} other {# steps}}"
            values={{ count: steps.length }}
          />
          {failed > 0 ? (
            <>
              {" · "}
              <FormattedMessage
                id="activity.failedCount"
                defaultMessage="{count, plural, one {# failed} other {# failed}}"
                values={{ count: failed }}
              />
            </>
          ) : null}
        </span>
        {steps.some(showStepTaint) ? <TaintMark /> : null}
        <ChevronRight size={14} aria-hidden="true" className="tool-group__chevron" />
      </summary>
      <div className="tool-group__steps">{children}</div>
    </details>
  );
}

/** What a run said and did, in order. */
export function ActivityTimeline({
  steps,
  botId,
}: {
  readonly steps: readonly ActivityStep[];
  /** The bot whose computer these steps ran on; lets a file write be undone. */
  readonly botId?: string;
}): React.ReactElement {
  const advanced = useAdvancedMode();
  const undoOf = (step: ActivityStep, bot: string | undefined): React.ReactNode => {
    const id = UNDOABLE.has(step.tool ?? "")
      ? UNDO_ID.exec(step.summary_redacted ?? "")?.[1]
      : null;
    const blocked = parseBlockedSite(step.summary_redacted, step.args_redacted);
    if (bot && blocked) {
      return <AllowSiteCard botId={bot} host={blocked.host} byRule={blocked.byRule} />;
    }
    return bot && id ? <UndoButton botId={bot} undoId={id} /> : null;
  };
  if (!advanced) {
    return (
      <>
        {groupSteps(steps).map((part, index) => {
          if (part.kind === "group") {
            return part.steps.length === 1 && part.steps[0] ? (
              <SimpleStep
                key={part.steps[0].call_id ?? String(index)}
                step={part.steps[0]}
                undo={undoOf(part.steps[0], botId)}
              />
            ) : (
              <StepGroup key={part.steps[0]?.call_id ?? String(index)} steps={part.steps}>
                {part.steps.map((step, i) => (
                  <SimpleStep
                    key={step.call_id ?? String(i)}
                    step={step}
                    undo={undoOf(step, botId)}
                  />
                ))}
              </StepGroup>
            );
          }
          const step = part.step;
          const plan = step.tool === "update_plan" ? readPlan(step.args_redacted) : null;
          if (plan) {
            return <PlanChecklist key={step.call_id ?? String(index)} rows={plan} />;
          }
          const question = step.tool === "ask_user" ? readQuestion(step.args_redacted) : null;
          if (question) {
            return <QuestionCard key={step.call_id ?? String(index)} question={question} />;
          }
          return (
            <div key={`note-${String(index)}`} className="turn__body">
              <SafeMarkdown content={step.text ?? ""} />
            </div>
          );
        })}
      </>
    );
  }
  const advancedStep = (step: ActivityStep, index: number): React.ReactElement => (
    <details key={step.call_id ?? String(index)} className="tool-line" data-status={step.status}>
      <summary>
        <StepIcon status={step.status} />{" "}
        <span>
          <StepLabel tool={step.tool ?? ""} status={step.status} />
        </span>{" "}
        <code>{step.tool}</code> <StepOutcome status={step.status} />{" "}
        {isComputerTool(step.tool) ? <AutoApprovedMark /> : null}
        {showStepTaint(step) ? <TaintBadge /> : null}
      </summary>
      <div className="tool-line__detail">
        {isComputerTool(step.tool) ? (
          <div className="tool-line__hint">
            <FormattedMessage
              id="chat.autoApproved"
              defaultMessage="Auto-approved: runs only inside the bot's computer"
            />
          </div>
        ) : null}
        {undoOf(step, botId)}
        <div>
          <strong>
            <FormattedMessage id="chat.toolArgsLabel" defaultMessage="Args (redacted):" />
          </strong>{" "}
          <code>{step.args_redacted}</code>
        </div>
        {typeof step.summary_redacted === "string" ? (
          <div>
            <strong>
              <FormattedMessage id="chat.toolResultLabel" defaultMessage="Result (redacted):" />
            </strong>{" "}
            <code>{step.summary_redacted}</code>
          </div>
        ) : null}
      </div>
    </details>
  );
  return (
    <>
      {groupSteps(steps).map((part, index) => {
        if (part.kind === "group") {
          return part.steps.length === 1 && part.steps[0] ? (
            advancedStep(part.steps[0], index)
          ) : (
            <StepGroup key={part.steps[0]?.call_id ?? String(index)} steps={part.steps}>
              {part.steps.map((step, i) => advancedStep(step, i))}
            </StepGroup>
          );
        }
        const step = part.step;
        const plan = step.tool === "update_plan" ? readPlan(step.args_redacted) : null;
        if (plan) {
          return <PlanChecklist key={step.call_id ?? String(index)} rows={plan} />;
        }
        return (
          <div key={`note-${String(index)}`} className="turn__body">
            <SafeMarkdown content={step.text ?? ""} />
          </div>
        );
      })}
    </>
  );
}

/**
 * A run's activity. While it works every step shows as it happens; once it has finished, the
 * whole of it folds into one line ("Worked through 12 steps") that opens to show what it did.
 * A run of a single step is left as it is.
 */
export function RunSteps({
  steps,
  finished,
  botId,
}: {
  readonly steps: readonly ActivityStep[];
  readonly finished: boolean;
  readonly botId?: string;
}): React.ReactElement {
  const timeline = <ActivityTimeline steps={steps} {...(botId ? { botId } : {})} />;
  const tools = steps.filter((step) => step.kind === "tool");
  // One step is already a single line; folding it would only add a click.
  if (!finished || tools.length < 2) {
    return timeline;
  }
  const failed = tools.filter((step) => step.status === "failed").length;
  const status: StepStatus = failed > 0 ? "failed" : "completed";
  return (
    <details className="run-activity" data-status={status}>
      <summary className="tool-line tool-line--simple" data-status={status}>
        <StepIcon status={status} />
        <span>
          <FormattedMessage
            id="activity.workedThrough"
            defaultMessage="{count, plural, one {Worked through # step} other {Worked through # steps}}"
            values={{ count: tools.length }}
          />
          {failed > 0 ? (
            <>
              {" · "}
              <FormattedMessage
                id="activity.failedCount"
                defaultMessage="{count, plural, one {# failed} other {# failed}}"
                values={{ count: failed }}
              />
            </>
          ) : null}
        </span>
        {tools.some(showStepTaint) ? <TaintMark /> : null}
        <ChevronRight size={14} aria-hidden="true" className="tool-group__chevron" />
      </summary>
      <div className="run-activity__steps">{timeline}</div>
    </details>
  );
}
