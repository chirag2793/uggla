import * as React from "react";
import { InterruptedStep } from "../chat/InterruptedStep";
import { TaintBadge } from "../chat/TaintBadge";
import {
  ChevronDown,
  ChevronUp,
  ExternalLink,
  FileText,
  Link2,
  Pause,
  Play,
  RotateCcw,
} from "lucide-react";
import {
  GlassDialog,
  GlassDialogContent,
  GlassDialogDescription,
  GlassDialogTitle,
} from "@/components/glass/dialog";
import { FormattedMessage, useIntl } from "react-intl";
import type { BackgroundTask, RunActivity, RunState } from "../../api/types";
import { SafeMarkdown } from "../../components/SafeMarkdown";
import { Badge, Banner, Button } from "../../components/ui";
import { startVisibleInterval } from "../../state/polling";
import { useUgglaApp } from "../../state/sessionStore";
import { ActivityTimeline } from "./ActivityTimeline";
import { notifyJob } from "./notify";

export const TASK_POLL_MS = 2_000;
/** A task that ended this short a time ago may be newer than the messages on screen. */
const JUST_ENDED_MS = 60_000;

export function isTaskActive(state: RunState): boolean {
  return state !== "completed" && state !== "failed" && state !== "cancelled";
}

function StateLabel({
  state,
  waiting = false,
  paused = false,
}: {
  readonly state: RunState;
  readonly waiting?: boolean;
  readonly paused?: boolean;
}): React.ReactElement {
  if (paused && state !== "completed" && state !== "failed" && state !== "cancelled") {
    return <FormattedMessage id="tasks.paused" defaultMessage="Paused" />;
  }
  if (waiting) {
    return <FormattedMessage id="tasks.waiting" defaultMessage="Waiting for a free slot" />;
  }
  switch (state) {
    case "completed":
      return <FormattedMessage id="tasks.completed" defaultMessage="Done" />;
    case "failed":
      return <FormattedMessage id="tasks.failed" defaultMessage="Failed" />;
    case "cancelled":
      return <FormattedMessage id="tasks.cancelled" defaultMessage="Cancelled" />;
    case "suspended_approval":
      return <FormattedMessage id="tasks.needsApproval" defaultMessage="Needs your approval" />;
    case "needs_attention":
      return <FormattedMessage id="tasks.needsAttention" defaultMessage="Needs attention" />;
    default:
      return <FormattedMessage id="tasks.running" defaultMessage="Running" />;
  }
}

function Elapsed({ task }: { readonly task: BackgroundTask }): React.ReactElement {
  const end = task.finished_at ? Date.parse(task.finished_at) : Date.now();
  const seconds = Math.max(0, Math.round((end - Date.parse(task.created_at)) / 1000));
  return seconds < 60 ? (
    <FormattedMessage id="tasks.seconds" defaultMessage="{count} sec" values={{ count: seconds }} />
  ) : (
    <FormattedMessage
      id="tasks.minutes"
      defaultMessage="{count} min"
      values={{ count: Math.floor(seconds / 60) }}
    />
  );
}

export function formatCost(microEur: number, locale: string): string {
  return new Intl.NumberFormat(locale, {
    style: "currency",
    currency: "EUR",
    minimumFractionDigits: 2,
    maximumFractionDigits: microEur > 0 && microEur < 10_000 ? 4 : 2,
  }).format(microEur / 1_000_000);
}

/** Minutes since the job last did anything, for a stuck job. */
function idleMinutes(task: BackgroundTask): number {
  return Math.max(0, Math.floor((Date.now() - Date.parse(task.last_progress_at)) / 60_000));
}

export interface JobControls {
  readonly onCancel: (runId: string) => void;
  readonly onPause: (runId: string) => void;
  readonly onResume: (runId: string) => void;
  readonly onRestart: (runId: string) => void;
}

/** Pause or resume, and restart when stuck. Cancel is offered separately. */
function ControlButtons({
  task,
  controls,
}: {
  readonly task: BackgroundTask;
  readonly controls: JobControls;
}): React.ReactElement | null {
  if (!isTaskActive(task.state)) {
    return null;
  }
  return (
    <>
      {task.paused ? (
        <Button
          variant="ghost"
          size="sm"
          onClick={() => {
            controls.onResume(task.run_id);
          }}
        >
          <Play size={14} aria-hidden="true" />
          <FormattedMessage id="tasks.resume" defaultMessage="Resume" />
        </Button>
      ) : (
        <Button
          variant="ghost"
          size="sm"
          onClick={() => {
            controls.onPause(task.run_id);
          }}
        >
          <Pause size={14} aria-hidden="true" />
          <FormattedMessage id="tasks.pause" defaultMessage="Pause" />
        </Button>
      )}
      {task.stalled ? (
        <Button
          variant="ghost"
          size="sm"
          onClick={() => {
            controls.onRestart(task.run_id);
          }}
        >
          <RotateCcw size={14} aria-hidden="true" />
          <FormattedMessage id="tasks.restart" defaultMessage="Restart from last step" />
        </Button>
      ) : null}
    </>
  );
}

/** What a finished job produced: files, pages and links, in one place. */
export function JobResults({
  activity,
}: {
  readonly activity: RunActivity;
}): React.ReactElement | null {
  if (activity.outputs.length === 0 && activity.links.length === 0) {
    return null;
  }
  return (
    <section className="job-results" aria-labelledby={`results-${activity.run_id}`}>
      <h3 id={`results-${activity.run_id}`}>
        <FormattedMessage id="tasks.results" defaultMessage="Results" />
      </h3>
      <ul>
        {activity.outputs.map((o) => (
          <li key={`${o.kind}:${o.label}`}>
            <FileText size={14} aria-hidden="true" />
            {o.kind === "page" ? (
              <FormattedMessage
                id="tasks.resultPage"
                defaultMessage="Page: {slug}"
                values={{ slug: o.label }}
              />
            ) : (
              <FormattedMessage
                id="tasks.resultFile"
                defaultMessage="File: {path}"
                values={{ path: o.label }}
              />
            )}
          </li>
        ))}
        {activity.links.map((href) => (
          <li key={href}>
            <Link2 size={14} aria-hidden="true" />
            <a href={href} target="_blank" rel="noopener noreferrer nofollow">
              {href}
            </a>
          </li>
        ))}
      </ul>
    </section>
  );
}

function TaskDialog({
  task,
  onClose,
  controls,
}: {
  readonly task: BackgroundTask;
  readonly onClose: () => void;
  readonly controls: JobControls;
}): React.ReactElement {
  const intl = useIntl();
  const { api } = useUgglaApp();
  const [activity, setActivity] = React.useState<RunActivity | null>(null);
  const [error, setError] = React.useState<string | null>(null);
  const [expanded, setExpanded] = React.useState(false);
  const active = isTaskActive(task.state);

  React.useEffect(() => {
    let stopped = false;
    const load = (): Promise<boolean> =>
      api
        .getRunActivity(task.run_id)
        .then((next) => {
          if (!stopped) {
            setActivity(next);
            setError(null);
          }
          return true;
        })
        .catch((err: unknown) => {
          if (!stopped) {
            setError(err instanceof Error ? err.message : String(err));
          }
          return false;
        });
    void load();
    const stopPolling = active ? startVisibleInterval(load, TASK_POLL_MS, true) : null;
    return () => {
      stopped = true;
      stopPolling?.();
    };
  }, [active, api, task.run_id]);

  const long = task.instructions.length > 220;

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
        className="ui-dialog-content task-dialog"
        closeLabel={intl.formatMessage({
          id: "ui.confirmDialog.close",
          defaultMessage: "Close dialog",
        })}
      >
        <div className="ui-dialog-header">
          <GlassDialogTitle className="ui-dialog-title">{task.title}</GlassDialogTitle>
          <Badge variant={task.state === "failed" ? "danger" : "info"}>
            <StateLabel state={task.state} paused={task.paused} />
          </Badge>
        </div>
        <GlassDialogDescription className="sr-only">
          <FormattedMessage
            id="tasks.dialogDescription"
            defaultMessage="Instructions and activity of this background task"
          />
        </GlassDialogDescription>
        <div
          className="task-dialog__body"
          // A scrollable region must be reachable by keyboard.
          // eslint-disable-next-line jsx-a11y/no-noninteractive-tabindex
          tabIndex={0}
        >
          <div className="task-dialog__instructions">
            <SafeMarkdown
              content={
                long && !expanded ? `${task.instructions.slice(0, 220)}…` : task.instructions
              }
            />
            {long ? (
              <Button
                variant="ghost"
                size="sm"
                aria-expanded={expanded}
                onClick={() => {
                  setExpanded((prev) => !prev);
                }}
              >
                {expanded ? (
                  <FormattedMessage id="tasks.showLess" defaultMessage="Show less" />
                ) : (
                  <FormattedMessage id="tasks.showMore" defaultMessage="Show more" />
                )}
              </Button>
            ) : null}
          </div>
          {task.tainted ? <TaintBadge /> : null}
          {error !== null ? (
            <Banner variant="danger" role="alert">
              {error}
            </Banner>
          ) : null}
          {activity ? (
            <>
              <ActivityTimeline steps={activity.steps} />
              {activity.reply ? (
                <div className="turn__body">
                  <SafeMarkdown content={activity.reply} />
                </div>
              ) : null}
              <JobResults activity={activity} />
            </>
          ) : null}
          {task.state === "needs_attention" ? <InterruptedStep runId={task.run_id} /> : null}
          {active && task.stalled ? (
            <Banner variant="warning">
              <FormattedMessage
                id="tasks.stalledHelp"
                defaultMessage="Nothing has happened for {minutes} min. It may be stuck on a slow site or tool. Restart it from its last finished step; work already done is not repeated."
                values={{ minutes: idleMinutes(task) }}
              />
            </Banner>
          ) : active && !task.paused ? (
            <p role="status" className="task-dialog__working">
              <FormattedMessage id="tasks.working" defaultMessage="Working…" />
            </p>
          ) : null}
        </div>
        {active ? (
          <div className="ui-dialog-footer">
            <ControlButtons task={task} controls={controls} />
            <Button
              variant="secondary"
              onClick={() => {
                controls.onCancel(task.run_id);
              }}
            >
              <FormattedMessage id="tasks.cancelTask" defaultMessage="Cancel task" />
            </Button>
          </div>
        ) : null}
      </GlassDialogContent>
    </GlassDialog>
  );
}

export interface BackgroundTasksProps {
  readonly sessionId: string;
  /** Changes when the conversation does something that may have started a task. */
  readonly refreshKey: string;
  /** A task ended, so its outcome is now in the conversation. */
  readonly onFinished: () => void;
  readonly onTasks: (runIds: readonly string[]) => void;
  /** The bots with unfinished work in this conversation. */
  readonly onBusyBots?: (botIds: readonly string[]) => void;
  /** Opens a task's own conversation. Returns false when it is not available to open. */
  readonly onOpenSession?: (sessionId: string) => boolean;
}

/** The background tasks of one conversation: a count, a list and each task's window. */
export function BackgroundTasks({
  sessionId,
  refreshKey,
  onFinished,
  onTasks,
  onOpenSession,
  onBusyBots,
}: BackgroundTasksProps): React.ReactElement | null {
  const intl = useIntl();
  const { api } = useUgglaApp();
  const [tasks, setTasks] = React.useState<readonly BackgroundTask[]>([]);
  const [open, setOpen] = React.useState(false);
  const [selectedId, setSelectedId] = React.useState<string | null>(null);
  const [error, setError] = React.useState<string | null>(null);
  const [tick, setTick] = React.useState(0);
  const [pulsing, setPulsing] = React.useState(false);
  // Which tasks were still running at the last look, per conversation, and which had ended. No
  // `ended` yet means nobody has looked.
  const lastLookRef = React.useRef<{ session: string; ids: Set<string>; ended?: Set<string> }>({
    session: sessionId,
    ids: new Set(),
  });
  // Which tasks were already waiting for approval, so each asks for attention once.
  const askingRef = React.useRef<Set<string>>(new Set());
  const prevTaskKeyRef = React.useRef<string>("");
  const prevBusyKeyRef = React.useRef<string>("");

  React.useEffect(() => {
    setTasks([]);
    setOpen(false);
    setSelectedId(null);
    setError(null);
    prevTaskKeyRef.current = "";
    prevBusyKeyRef.current = "";
  }, [sessionId]);

  React.useEffect(() => {
    let stopped = false;
    api
      .listSessionTasks(sessionId)
      .then((next) => {
        if (stopped || !Array.isArray(next)) {
          return;
        }
        const last = lastLookRef.current.session === sessionId ? lastLookRef.current : null;
        const before = last?.ids ?? new Set<string>();
        const endedNow = next.filter((t) => !isTaskActive(t.state));
        // A quick task starts and ends between two looks and is never seen running. On the first
        // look only one that has just ended counts: its outcome may have been added after the
        // messages were read.
        const ended = endedNow.some((t) =>
          last?.ended
            ? !last.ended.has(t.run_id)
            : Date.now() - Date.parse(t.finished_at ?? "") < JUST_ENDED_MS,
        );
        for (const t of next) {
          if (before.has(t.run_id) && !isTaskActive(t.state)) {
            notifyJob(t.state === "completed" ? "finished" : "failed", t.title, t.run_id);
          }
          if (t.state === "suspended_approval" && !askingRef.current.has(t.run_id)) {
            askingRef.current.add(t.run_id);
            notifyJob("needs_approval", t.title, t.run_id);
          } else if (t.state !== "suspended_approval") {
            askingRef.current.delete(t.run_id);
          }
        }
        lastLookRef.current = {
          session: sessionId,
          ended: new Set(endedNow.map((t) => t.run_id)),
          ids: new Set(next.filter((t) => isTaskActive(t.state)).map((t) => t.run_id)),
        };
        setTasks((prev) => (JSON.stringify(prev) === JSON.stringify(next) ? prev : next));
        const ids = next.map((t) => t.run_id);
        const taskKey = ids.join("\0");
        if (taskKey !== prevTaskKeyRef.current) {
          prevTaskKeyRef.current = taskKey;
          onTasks(ids);
        }
        const busyIds = [
          ...new Set(next.filter((t) => isTaskActive(t.state)).map((t) => t.bot_id)),
        ];
        const busyKey = busyIds.join("\0");
        if (busyKey !== prevBusyKeyRef.current) {
          prevBusyKeyRef.current = busyKey;
          onBusyBots?.(busyIds);
        }
        if (ended) {
          setPulsing(true);
          window.setTimeout(() => {
            setPulsing(false);
          }, 1_400);
          onFinished();
        }
      })
      .catch(() => {
        // The conversation works without the list; the next look tries again.
      });
    return () => {
      stopped = true;
    };
  }, [api, onBusyBots, onFinished, onTasks, refreshKey, sessionId, tick]);

  const running = tasks.filter((t) => isTaskActive(t.state)).length;

  React.useEffect(() => {
    if (running === 0) {
      return;
    }
    return startVisibleInterval(
      () => {
        setTick((n) => n + 1);
      },
      TASK_POLL_MS,
      true,
    );
  }, [running]);

  const act = (work: Promise<unknown>): void => {
    work
      .then(() => {
        setError(null);
        setTick((n) => n + 1);
      })
      .catch((err: unknown) => {
        setError(err instanceof Error ? err.message : String(err));
      });
  };
  const controls: JobControls = {
    onCancel: (runId) => {
      act(api.cancelRun(runId));
    },
    onPause: (runId) => {
      act(api.pauseRun(runId));
    },
    onResume: (runId) => {
      act(api.resumeRun(runId));
    },
    onRestart: (runId) => {
      act(api.restartRun(runId));
    },
  };

  if (tasks.length === 0) {
    return null;
  }
  const selected = tasks.find((t) => t.run_id === selectedId) ?? null;

  return (
    <div className="tasks">
      {error !== null ? (
        <Banner variant="danger" role="alert">
          {error}
        </Banner>
      ) : null}
      {open ? (
        <section className="tasks__list" aria-labelledby="tasks-heading">
          <h2 id="tasks-heading">
            <FormattedMessage id="tasks.heading" defaultMessage="Team and background tasks" />
          </h2>
          <ul>
            {[...tasks].reverse().map((task) => (
              <li key={task.run_id}>
                <button
                  type="button"
                  className="tasks__item"
                  onClick={() => {
                    setSelectedId(task.run_id);
                    setOpen(false);
                  }}
                >
                  <span className="tasks__title">{task.title}</span>
                  <small>
                    {task.bot_name !== "" ? (
                      <>
                        <strong>{task.bot_name}</strong>
                        {" · "}
                        {task.kind === "thread" ? (
                          <FormattedMessage id="tasks.kindThread" defaultMessage="Conversation" />
                        ) : (
                          <FormattedMessage id="tasks.kindTask" defaultMessage="Task" />
                        )}
                        {" · "}
                      </>
                    ) : null}
                    <StateLabel state={task.state} waiting={task.waiting} paused={task.paused} /> ·{" "}
                    <Elapsed task={task} />
                    {task.cost_micro_eur > 0 ? (
                      <>
                        {" · "}
                        {formatCost(task.cost_micro_eur, intl.locale)}
                      </>
                    ) : null}
                  </small>
                  {task.stalled && isTaskActive(task.state) ? (
                    <small className="tasks__stalled">
                      <FormattedMessage
                        id="tasks.stalled"
                        defaultMessage="No progress for {minutes} min"
                        values={{ minutes: idleMinutes(task) }}
                      />
                    </small>
                  ) : null}
                  {task.failure !== null && task.failure !== undefined && task.failure !== "" ? (
                    <small className="tasks__failure">{task.failure}</small>
                  ) : null}
                  {task.reply !== null && task.reply !== undefined && task.reply !== "" ? (
                    <small className="tasks__reply">{task.reply.slice(0, 160)}</small>
                  ) : null}
                </button>
                {onOpenSession ? (
                  <Button
                    variant="ghost"
                    size="sm"
                    onClick={() => {
                      if (onOpenSession(task.task_session_id)) {
                        setOpen(false);
                      } else {
                        setSelectedId(task.run_id);
                        setOpen(false);
                      }
                    }}
                  >
                    <ExternalLink size={14} aria-hidden="true" />
                    <FormattedMessage id="tasks.open" defaultMessage="Open" />
                  </Button>
                ) : null}
                <ControlButtons task={task} controls={controls} />
                {isTaskActive(task.state) ? (
                  <Button
                    variant="ghost"
                    size="sm"
                    onClick={() => {
                      controls.onCancel(task.run_id);
                    }}
                  >
                    <FormattedMessage id="tasks.cancel" defaultMessage="Cancel" />
                  </Button>
                ) : null}
              </li>
            ))}
          </ul>
        </section>
      ) : null}
      <button
        type="button"
        className={running > 0 ? "tasks__pill" : "tasks__pill tasks__pill--idle"}
        data-pulse={pulsing}
        aria-expanded={open}
        onClick={() => {
          setOpen((prev) => !prev);
        }}
      >
        {running > 0 ? (
          <FormattedMessage
            id="tasks.runningCount"
            defaultMessage="{count, plural, one {# task} other {# tasks}} running in the background"
            values={{ count: running }}
          />
        ) : (
          // Nothing running: no count, since finished tasks are history, not work in progress.
          // The pill stays (quietly) so that history can still be opened.
          <FormattedMessage id="tasks.history" defaultMessage="Task history" />
        )}
        {open ? (
          <ChevronDown size={14} aria-hidden="true" />
        ) : (
          <ChevronUp size={14} aria-hidden="true" />
        )}
      </button>
      {selected ? (
        <TaskDialog
          task={selected}
          onClose={() => {
            setSelectedId(null);
          }}
          controls={controls}
        />
      ) : null}
    </div>
  );
}
