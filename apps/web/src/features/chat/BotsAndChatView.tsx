import * as React from "react";
import { ModelKeyNudge } from "../settings/ModelKeyNudge";
import {
  ArrowDown,
  ArrowUp,
  ChevronDown,
  History,
  Monitor,
  MonitorPlay,
  Plus,
  Settings2,
  Square,
} from "lucide-react";
import { FormattedMessage, useIntl } from "react-intl";
import { ApiError } from "../../api/client";
import { AnswerContext, RunSteps } from "../tasks/ActivityTimeline";
import { RunResults, resultsOf } from "../tasks/RunResults";
import { botTemplates } from "./botTemplates";
import { useFreshText } from "./freshText";
import { useSmoothedReply } from "./smoothReply";
import {
  completeMention,
  leadingMention,
  MentionChip,
  MentionMenu,
  mentionMatches,
  mentionQuery,
} from "./MentionMenu";
import { BackgroundTasks } from "../tasks/BackgroundTasks";
import {
  createInitialAgentEventState,
  reduceAgentEvent,
  selectToolCalls,
  type AgentEventStoreState,
  type RunStreamState,
  type ToolCallEntry,
} from "../../api/eventReducer";
import type { ActivityStep, BotRecord, MessageView, RunActivity } from "../../api/types";
import { BrandMark } from "../../components/BrandMark";
import { Constellation, useFitSize } from "../../components/Constellation";
import { SafeMarkdown } from "../../components/SafeMarkdown";
import { copyText } from "../../components/copyText";
import { AppLink, Banner, Button, Tooltip } from "../../components/ui";
import { formatExplicitTimestamp } from "../../i18n";
import { deliverVoiceTranscript, getPlatformCapabilities } from "../../platform";
import { useAdvancedMode } from "../../state/interfaceMode";
import { useUgglaApp } from "../../state/sessionStore";
import { APPROVER_ROLES } from "../approvals/usePendingApprovals";
import type { AvatarMood } from "../../avatars/avatar-types";
import { GlassAvatarGroup } from "@/components/glass/avatar";
import { BotAvatar } from "./BotAvatar";
import { ConversationPanel } from "./ConversationPanel";
import { InlineApprovals } from "./InlineApprovals";
import { FlightPicker } from "./FlightPicker";
import { InterruptedStep } from "./InterruptedStep";
import { TaintBadge } from "./TaintBadge";
import { showRunTaint } from "./taintSource";
import { reportBusy } from "../../state/busyBots";
import { LiveStep } from "./LiveStep";
import {
  attachmentNote,
  ComposerAttachments,
  type PendingAttachment,
  SentAttachments,
  splitAttachments,
} from "./attachments";
import { PeekOwl } from "./PeekOwl";
import { useWorkspace } from "./workspace";

/** Timeline items drawn at once; "show earlier" reveals this many more. */
const TIMELINE_PAGE = 150;

/** One line on a bot's card: the start of its instructions, else the model it uses. */
function aboutBot(bot: BotRecord, model: string): string {
  const raw = bot.config["system_prompt"];
  const first = typeof raw === "string" ? (raw.trim().split("\n")[0] ?? "") : "";
  if (first === "") {
    return model;
  }
  return first.length > 90 ? `${first.slice(0, 87)}...` : first;
}
const LazyComputerPanel = React.lazy(() =>
  import("../liveview/LiveViewPanel").then((m) => ({ default: m.LiveViewPanel })),
);

/** Matches the server's upload cap, so an oversize file is refused before it is read. */
const MAX_ATTACHMENT_BYTES = 10 * 1024 * 1024;

function readFileAsBase64(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onerror = () => {
      reject(new Error("Could not read the file"));
    };
    reader.onload = () => {
      const url = typeof reader.result === "string" ? reader.result : "";
      resolve(url.slice(url.indexOf(",") + 1));
    };
    reader.readAsDataURL(file);
  });
}

function getMessageTimestamp(msg: MessageView, capturedTimestamps: Map<string, string>): string {
  if (msg.created_at) {
    return msg.created_at;
  }
  const existing = capturedTimestamps.get(msg.id);
  if (existing !== undefined) {
    return existing;
  }
  const created = new Date().toISOString();
  capturedTimestamps.set(msg.id, created);
  return created;
}

function getRunTimestamp(
  runId: string,
  storedCreatedAt: string | undefined,
  runTimestamps: Map<string, string>,
): string {
  if (storedCreatedAt) {
    return storedCreatedAt;
  }
  const existing = runTimestamps.get(runId);
  if (existing !== undefined) {
    return existing;
  }
  const created = new Date().toISOString();
  runTimestamps.set(runId, created);
  return created;
}

function isRunActive(state: RunStreamState["state"]): boolean {
  return (
    state === "queued" ||
    state === "running" ||
    state === "paused_lease" ||
    state === "suspended_approval"
  );
}

function moodFor(state: RunStreamState["state"] | null): AvatarMood {
  switch (state) {
    case "queued":
      return "thinking";
    case "running":
      return "working";
    case "suspended_approval":
      return "needs-approval";
    case "needs_attention":
    case "failed":
      return "error";
    default:
      return "idle";
  }
}

/** What the owl beside a reply is doing: looking about until there is something to show, then
 *  busy while it uses a tool or writes. */
function replyMood(run: RunTurn): AvatarMood {
  if (run.state === "suspended_approval") {
    return "needs-approval";
  }
  if (!isRunActive(run.state)) {
    return "idle";
  }
  const usingTool = run.steps.some((s) => s.kind === "tool" && s.status === "pending");
  return usingTool || run.reply.length > 0 ? "working" : "thinking";
}

/** One reply, from the live stream or from what the server stored. */
interface RunTurn {
  readonly runId: string;
  readonly state: RunStreamState["state"];
  readonly steps: readonly ActivityStep[];
  readonly reply: string;
  readonly tainted: boolean;
  readonly error: string | null;
  /** The model that answered, when the one asked could not. */
  readonly answeredBy: string | null;
}

/** Text after the last tool call is the reply; earlier text stays in its place. */
function liveTurn(run: RunStreamState, toolCalls: readonly ToolCallEntry[]): RunTurn {
  const byId = new Map(toolCalls.map((entry) => [entry.callId, entry]));
  const last = run.segments.at(-1);
  const reply = last?.kind === "note" ? last.text : "";
  const earlier = last?.kind === "note" ? run.segments.slice(0, -1) : run.segments;
  const steps = earlier.flatMap<ActivityStep>((segment) => {
    if (segment.kind === "note") {
      return [{ kind: "note", text: segment.text }];
    }
    const entry = byId.get(segment.callId);
    return entry
      ? [
          {
            kind: "tool",
            call_id: entry.callId,
            tool: entry.tool,
            args_redacted: entry.argsRedacted,
            summary_redacted: entry.summaryRedacted,
            tainted: entry.tainted,
            status: entry.status,
          },
        ]
      : [];
  });
  return {
    runId: run.runId,
    state: run.state,
    steps,
    reply,
    tainted: run.tainted,
    error: run.error ?? (run.state === "failed" ? run.reason : null),
    answeredBy: run.answeredBy,
  };
}

type TimelineItem =
  | {
      readonly kind: "message";
      readonly key: string;
      readonly message: MessageView;
      readonly timestamp: string;
    }
  | {
      readonly kind: "run";
      readonly key: string;
      readonly run: RunTurn;
      readonly timestamp: string;
    };

/** The calendar day of a timestamp in the chosen time zone, for the date separators. */
/** Only the newest rows carry a Copy button; older text can still be selected. */
const RECENT_COPYABLE = 40;

const dayFormatters = new Map<string, Intl.DateTimeFormat>();
const dayKeys = new Map<string, string>();

function dayKey(iso: string, timeZone: string): string {
  // Remembered, because every streamed update redraws the whole visible list.
  const cacheKey = `${timeZone}|${iso}`;
  const known = dayKeys.get(cacheKey);
  if (known !== undefined) {
    return known;
  }
  const date = new Date(iso);
  let key = iso;
  if (!Number.isNaN(date.getTime())) {
    let formatter = dayFormatters.get(timeZone);
    if (!formatter) {
      formatter = new Intl.DateTimeFormat("en-CA", { timeZone });
      dayFormatters.set(timeZone, formatter);
    }
    key = formatter.format(date);
  }
  if (dayKeys.size > 20_000) {
    dayKeys.clear();
  }
  dayKeys.set(cacheKey, key);
  return key;
}

/**
 * The left column of a bot's reply: its avatar on the first of a run of replies, empty space
 * on the rest so the cards line up. The name is only read out, the picture is enough to see.
 */
function AuthorColumn({
  name,
  config,
  mood = "idle",
  settled = false,
}: {
  readonly name: string | undefined;
  readonly config: Readonly<Record<string, unknown>> | undefined;
  readonly mood?: AvatarMood;
  /** The reply was written while on screen and has just ended. */
  readonly settled?: boolean;
}): React.ReactElement {
  return (
    <div className="turn__avatar" data-mood={mood} data-settled={settled}>
      {name !== undefined ? (
        <>
          <BotAvatar name={name} config={config} mood={mood} />
          <span className="sr-only">{name}</span>
        </>
      ) : null}
    </div>
  );
}

interface AuthorProps {
  /** Set on the first reply of a run of replies, to show the bot's avatar beside it. */
  readonly authorName?: string | undefined;
  readonly authorConfig?: Readonly<Record<string, unknown>> | undefined;
}

function isBotTurn(item: TimelineItem): boolean {
  return item.kind === "run" || item.message.role === "assistant";
}

/** The other bot whose answer this row carries ("Reply from Math Bot"), while that bot exists. */
function replyingBot(item: TimelineItem, bots: readonly BotRecord[]): BotRecord | undefined {
  if (item.kind !== "message" || item.message.role !== "assistant") return undefined;
  const name = /^\*\*Reply from ([^\n]+)\*\*(?:\r?\n|$)/.exec(item.message.content)?.[1];
  if (name === undefined) return undefined;
  return bots.find((b) => b.name.trim().toLowerCase() === name.trim().toLowerCase());
}

function Timestamp({
  iso,
  timeZone,
}: {
  readonly iso: string;
  readonly timeZone: string;
}): React.ReactElement {
  return (
    <time className="chat-time" dateTime={iso}>
      {formatExplicitTimestamp(iso, timeZone)}
    </time>
  );
}

/** Copies text, then says so for a moment. No state, so a long history stays cheap to draw. */
interface CopyLabels {
  readonly copy: string;
  readonly copied: string;
  readonly copyFailed: string;
  readonly retry: string;
  readonly more: string;
  readonly less: string;
}

function CopyButton({
  text,
  labels,
}: {
  readonly text: string;
  readonly labels: CopyLabels;
}): React.ReactElement {
  return (
    <button
      type="button"
      className="turn__copy"
      onClick={(event) => {
        const button = event.currentTarget;
        void copyText(text).then((ok) => {
          button.dataset["copied"] = ok ? "true" : "failed";
          window.setTimeout(() => {
            delete button.dataset["copied"];
          }, 1_500);
        });
      }}
    >
      <span className="turn__copy-idle">{labels.copy}</span>
      <span className="turn__copy-done">{labels.copied}</span>
      <span className="turn__copy-failed" role="status">
        {labels.copyFailed}
      </span>
    </button>
  );
}

const CLAMP_CHARS = 700;
const CLAMP_LINES = 12;

/** On a phone the computer opens below the chat, out of sight: bring it into view. */
function revealOnPhone(panel: HTMLElement | null): void {
  if (
    panel &&
    typeof window.matchMedia === "function" &&
    window.matchMedia("(max-width: 47.99rem)").matches
  ) {
    panel.scrollIntoView({ block: "start" });
  }
}

/** A long message you sent folds to a few lines, so it does not push the conversation away. */
function ClampedBody({
  content,
  labels,
  lead,
}: {
  readonly content: string;
  readonly labels: CopyLabels;
  readonly lead?: React.ReactNode;
}): React.ReactElement {
  const long =
    content.length > CLAMP_CHARS || content.split("\n", CLAMP_LINES + 1).length > CLAMP_LINES;
  const [open, setOpen] = React.useState(false);
  return (
    <>
      <div className="turn__body" data-clamped={long && !open}>
        {lead}
        <SafeMarkdown content={content} />
      </div>
      {long ? (
        <button
          type="button"
          className="turn__more"
          aria-expanded={open}
          onClick={() => {
            setOpen((prev) => !prev);
          }}
        >
          {open ? labels.less : labels.more}
        </button>
      ) : null}
    </>
  );
}

/** What the person sent: the text, then any files that went with it, shown as cards. */
function UserBody({
  content,
  copyLabels,
  bots,
  ownBotId,
}: {
  readonly content: string;
  readonly copyLabels: CopyLabels | undefined;
  readonly bots: readonly BotRecord[];
  readonly ownBotId: string | undefined;
}): React.ReactElement {
  const split = splitAttachments(content);
  const { files } = split;
  const addressed = leadingMention(bots, ownBotId, split.text);
  const text = addressed ? addressed.rest : split.text;
  const lead = addressed ? <MentionChip bot={addressed.bot} /> : null;
  return (
    <>
      {text.length === 0 && !lead ? null : copyLabels ? (
        <ClampedBody content={text} labels={copyLabels} lead={lead} />
      ) : (
        <div className="turn__body">
          {lead}
          <SafeMarkdown content={text} />
        </div>
      )}
      <SentAttachments files={files} />
    </>
  );
}

const TimelineMessageRow = React.memo(function TimelineMessageRow({
  item,
  timeZone,
  copyLabels,
  onRetry,
  authorName,
  authorConfig,
  bots,
  ownBotId,
}: {
  readonly item: Extract<TimelineItem, { kind: "message" }>;
  readonly bots: readonly BotRecord[];
  readonly ownBotId: string | undefined;
  readonly timeZone: string;
  /** Left out for older rows, which keeps a long history light to draw. */
  readonly copyLabels: CopyLabels | undefined;
  /** Given to the newest message of the person, to send it again. */
  readonly onRetry?: ((text: string) => void) | undefined;
} & AuthorProps): React.ReactElement {
  const { message, timestamp } = item;
  // A reply from another bot arriving is not something the person typed.
  const autoReply =
    message.role === "user" ? /^\[Automatic: reply from ([^\]]+)\]/.exec(message.content) : null;
  if (autoReply) {
    return (
      <article data-timeline-item="true" data-message-id={message.id} className="turn turn--note">
        <FormattedMessage
          id="chat.botReplyArrived"
          defaultMessage="Reply from {botName} arrived. Picking it up now."
          values={{ botName: autoReply[1] }}
        />
      </article>
    );
  }
  const meta = (
    <div className="turn__meta">
      {message.tainted ? <TaintBadge /> : null}
      <Timestamp iso={timestamp} timeZone={timeZone} />
      {copyLabels ? <CopyButton text={message.content} labels={copyLabels} /> : null}
      {copyLabels && onRetry ? (
        <button
          type="button"
          className="turn__copy"
          onClick={() => {
            onRetry(message.content);
          }}
        >
          {copyLabels.retry}
        </button>
      ) : null}
    </div>
  );
  if (message.role === "assistant") {
    const replyBot = replyingBot(item, bots);
    return (
      <article
        data-timeline-item="true"
        data-message-id={message.id}
        className="turn turn--assistant"
      >
        <span className="sr-only">{message.role}</span>
        <AuthorColumn
          name={replyBot ? replyBot.name : authorName}
          config={replyBot ? replyBot.config : authorConfig}
        />
        <div className="turn__main">
          <div className="turn__card">
            <div className="turn__body">
              <SafeMarkdown content={message.content} />
            </div>
          </div>
          {meta}
        </div>
      </article>
    );
  }
  return (
    <article
      data-timeline-item="true"
      data-message-id={message.id}
      className={`turn turn--${message.role}`}
    >
      <span className="sr-only">{message.role}</span>
      {message.role === "user" ? (
        <UserBody
          content={message.content}
          copyLabels={copyLabels}
          bots={bots}
          ownBotId={ownBotId}
        />
      ) : (
        <div className="turn__body">
          <SafeMarkdown content={message.content} />
        </div>
      )}
      {meta}
    </article>
  );
});

function RunStatus({ state }: { readonly state: RunStreamState["state"] }): React.ReactElement {
  switch (state) {
    case "completed":
      return <></>;
    case "cancelled":
      return <FormattedMessage id="chat.runCancelled" defaultMessage="Cancelled" />;
    case "failed":
      return <FormattedMessage id="chat.runFailed" defaultMessage="Failed" />;
    case "suspended_approval":
      return <FormattedMessage id="chat.runWaiting" defaultMessage="Waiting for approval" />;
    case "paused_lease":
      return (
        <FormattedMessage id="chat.runPaused" defaultMessage="Paused while you have control" />
      );
    default:
      return (
        <span className="shimmer-text">
          <FormattedMessage id="chat.runWorking" defaultMessage="Working…" />
        </span>
      );
  }
}

const TimelineRunRow = React.memo(function TimelineRunRow({
  item,
  timeZone,
  botId,
  copyLabels,
  authorName,
  authorConfig,
}: {
  readonly item: Extract<TimelineItem, { kind: "run" }>;
  readonly timeZone: string;
  readonly copyLabels: CopyLabels | undefined;
  readonly botId?: string | undefined;
} & AuthorProps): React.ReactElement {
  const { run, timestamp } = item;
  const active = isRunActive(run.state);
  // Only a reply that was seen being written moves when it finishes; history stays still.
  const [wasLive] = React.useState(active);
  const working = active && (run.state === "running" || run.state === "queued");
  // What has arrived is drawn a little at a time, so it flows instead of landing in lumps.
  const reply = useSmoothedReply(run.reply, wasLive && run.state !== "cancelled", !active);
  const writing = active || reply.length < run.reply.length;
  const replyRef = useFreshText(writing);
  // A model can put nothing but line breaks between two tool calls; drawn, that is an empty
  // block with a divider under it.
  const steps = run.steps.filter((s) => s.kind !== "note" || (s.text ?? "").trim() !== "");
  return (
    <article data-timeline-item="true" data-run-id={run.runId} className="turn turn--assistant">
      <span className="sr-only">assistant</span>
      <AuthorColumn
        name={authorName}
        config={authorConfig}
        mood={replyMood(run)}
        settled={wasLive && !active}
      />
      <div className="turn__main">
        <div className="turn__card" data-live={wasLive} data-working={working}>
          {active && run.steps.length === 0 && run.reply.length === 0 ? (
            <span className="typing-dots" aria-hidden="true">
              <span />
              <span />
              <span />
            </span>
          ) : null}
          {steps.length > 0 ? (
            <div className="turn__activity">
              <RunSteps steps={steps} finished={!active} {...(botId ? { botId } : {})} />
            </div>
          ) : null}
          {run.reply.length > 0 ? (
            <div ref={replyRef} className={`turn__body${writing ? " turn__body--streaming" : ""}`}>
              <SafeMarkdown content={reply} streaming={writing} />
            </div>
          ) : !active && run.state === "failed" && run.error === null ? (
            <p className="turn__empty">
              <FormattedMessage
                id="chat.runFailedNoReason"
                defaultMessage="This run stopped before it finished, without a reason from the bot. Send your message again to retry."
              />
            </p>
          ) : !active && run.state === "completed" && run.error === null ? (
            <p className="turn__empty">
              <FormattedMessage
                id="chat.runNoReply"
                defaultMessage="Finished without writing a reply."
              />
            </p>
          ) : null}
          {!active ? <RunResults results={resultsOf(run.steps)} botId={botId} /> : null}
        </div>
        <div className="turn__meta">
          {showRunTaint(run) ? <TaintBadge /> : null}
          <span className="turn__state">
            <RunStatus state={run.state} />
          </span>
          <Timestamp iso={timestamp} timeZone={timeZone} />
          {run.answeredBy !== null ? (
            <span>
              <FormattedMessage
                id="chat.answeredBy"
                defaultMessage="Answered by {model}, because the usual model could not"
                values={{ model: run.answeredBy }}
              />
            </span>
          ) : null}
          {copyLabels && run.reply.length > 0 && !isRunActive(run.state) ? (
            <CopyButton text={run.reply} labels={copyLabels} />
          ) : null}
        </div>
        {run.state === "needs_attention" ? <InterruptedStep runId={run.runId} /> : null}
        {run.error !== null ? (
          <Banner variant="danger" role="alert">
            {run.error}
          </Banner>
        ) : null}
      </div>
    </article>
  );
});

/** The chat. A choice made on a question card goes in as the person's next message. */
export function BotsAndChatView(): React.ReactElement {
  const [answer, setAnswer] = React.useState<((text: string) => void) | null>(null);
  return (
    <AnswerContext.Provider value={answer}>
      <ChatScreen registerAnswer={setAnswer} />
    </AnswerContext.Provider>
  );
}

function ChatScreen({
  registerAnswer,
}: {
  readonly registerAnswer: (answer: ((text: string) => void) | null) => void;
}): React.ReactElement {
  const intl = useIntl();
  const advancedMode = useAdvancedMode();
  const { api, ws, wsState, timeZone, hasRole } = useUgglaApp();
  const {
    selectedBot,
    selectedSession,
    errorMessage,
    auditFeedback,
    dialog,
    setDialog,
    setError,
    createSession,
    modelOf,
    harness,
    sessions,
    selectSession,
    adoptSession,
    bots,
    selectBot,
    startFromTemplate,
    openGroup,
  } = useWorkspace();
  const [showConversation, setShowConversation] = React.useState(false);
  const selectedSessionId = selectedSession?.id ?? null;
  const openTaskSession = React.useCallback(
    (id: string): boolean => {
      const found = sessions.find((s) => s.id === id);
      if (!found) {
        return false;
      }
      selectSession(found);
      return true;
    },
    [selectSession, sessions],
  );

  const [showComputer, setShowComputer] = React.useState(false);
  const [messages, setMessages] = React.useState<MessageView[]>([]);
  const [storedRuns, setStoredRuns] = React.useState<{
    readonly session: string;
    readonly runs: readonly RunActivity[];
  }>({ session: "", runs: [] });
  const [reloadKey, setReloadKey] = React.useState(0);
  // Counts sent messages. One that mentions another bot starts a task there, which shows nothing
  // here by itself.
  const [sentCount, setSentCount] = React.useState(0);
  const [taskRunIds, setTaskRunIds] = React.useState<readonly string[]>([]);
  const capturedTimestampsRef = React.useRef<Map<string, string>>(new Map());
  const runTimestampsRef = React.useRef<Map<string, string>>(new Map());
  const sentRef = React.useRef<Map<string, string>>(new Map());

  const [eventState, setEventState] = React.useState<AgentEventStoreState>(() =>
    createInitialAgentEventState(),
  );
  const [draft, setDraft] = React.useState("");
  const [isSending, setIsSending] = React.useState(false);
  const [voiceNotice, setVoiceNotice] = React.useState(false);
  const composerRef = React.useRef<HTMLTextAreaElement | null>(null);
  // `@` at the start of a message names a bot to send it to; the menu completes the name.
  const [caret, setCaret] = React.useState(0);
  const [mentionIndex, setMentionIndex] = React.useState(0);
  const [mentionClosed, setMentionClosed] = React.useState(false);
  const pendingCaretRef = React.useRef<number | null>(null);

  const [timelineEl, setTimelineEl] = React.useState<HTMLDivElement | null>(null);
  const [pinnedToBottom, setPinnedToBottom] = React.useState(true);
  // How many of the newest timeline items are drawn. Older ones are one click away.
  const [shownCount, setShownCount] = React.useState(TIMELINE_PAGE);
  React.useEffect(() => {
    setShownCount(TIMELINE_PAGE);
  }, [selectedSessionId]);

  // Connect WS & subscribe to incoming frames
  React.useEffect(() => {
    ws.connect();
    const unsubFrame = ws.onFrame((frame) => {
      if ("delta" in frame || "tool_call" in frame || "run_state" in frame) {
        const runId =
          "delta" in frame
            ? frame.delta.run_id
            : "tool_call" in frame
              ? frame.tool_call.run_id
              : frame.run_state.run_id;
        if (!runTimestampsRef.current.has(runId)) {
          runTimestampsRef.current.set(runId, new Date().toISOString());
        }
      }
      setEventState((prev) => reduceAgentEvent(prev, frame));
    });
    return () => {
      unsubFrame();
    };
  }, [ws]);

  // Subscribe WS for selectedSessionId
  React.useEffect(() => {
    // Keep only what was just sent to the session being opened.
    setMessages((prev) => prev.filter((m) => sentRef.current.get(m.id) === selectedSessionId));
    setTaskRunIds([]);
    if (!selectedSessionId) {
      return;
    }
    ws.subscribe(selectedSessionId);
    return () => {
      ws.unsubscribe(selectedSessionId);
    };
  }, [selectedSessionId, ws]);

  // Load stored messages and activity; again when a background task reports back
  React.useEffect(() => {
    if (!selectedSessionId) {
      return;
    }
    let cancelled = false;

    void api
      .listMessages(selectedSessionId)
      .then((loaded) => {
        if (cancelled) {
          return;
        }
        const nowIso = new Date().toISOString();
        for (const msg of loaded) {
          if (!capturedTimestampsRef.current.has(msg.id)) {
            capturedTimestampsRef.current.set(msg.id, nowIso);
          }
        }
        setMessages((prev) => [
          ...loaded,
          ...prev.filter((m) => !loaded.some((l) => l.id === m.id)),
        ]);
        setPinnedToBottom(true);
      })
      .catch((err: unknown) => {
        if (!cancelled) {
          setError(err instanceof Error ? err.message : "Failed to load messages");
        }
      });

    void api
      .listSessionRuns(selectedSessionId)
      .then((runs) => {
        if (!cancelled && Array.isArray(runs)) {
          setStoredRuns({ session: selectedSessionId, runs });
        }
      })
      .catch(() => {
        // Messages still show; only the stored activity is missing.
      });

    return () => {
      cancelled = true;
    };
  }, [api, reloadKey, selectedSessionId, setError]);

  const handleTaskFinished = React.useCallback(() => {
    setReloadKey((n) => n + 1);
  }, []);

  // Subscribe to voice transcript events (never auto-sends)
  React.useEffect(() => {
    const platform = getPlatformCapabilities();
    return platform.onVoiceTranscript((event) => {
      const cursor = composerRef.current?.selectionStart ?? undefined;
      setDraft((prev) => deliverVoiceTranscript(prev, event, cursor).nextDraft);
      setVoiceNotice(true);
    });
  }, []);

  const fileInputRef = React.useRef<HTMLInputElement>(null);
  const [isUploading, setIsUploading] = React.useState(false);

  const [attachments, setAttachments] = React.useState<readonly PendingAttachment[]>([]);
  const attachmentsUploading = attachments.some((a) => a.status === "uploading");
  const readyAttachments = attachments.filter((a) => a.status === "ready");

  const removeAttachment = React.useCallback((key: string) => {
    setAttachments((prev) => {
      const gone = prev.find((a) => a.key === key);
      if (gone?.previewUrl) {
        URL.revokeObjectURL(gone.previewUrl);
      }
      return prev.filter((a) => a.key !== key);
    });
  }, []);

  // Uploads each file to the bot's workspace and shows it as a card. Never sends.
  const handleAttach = async (event: React.ChangeEvent<HTMLInputElement>): Promise<void> => {
    const files = Array.from(event.target.files ?? []);
    event.target.value = "";
    if (files.length === 0 || !selectedBot) {
      return;
    }
    setError(null);
    await Promise.all(
      files.map(async (file) => {
        const key = `${file.name}-${String(file.size)}-${String(Date.now())}-${String(Math.random())}`;
        if (file.size > MAX_ATTACHMENT_BYTES) {
          setAttachments((prev) => [
            ...prev,
            {
              key,
              name: file.name,
              size: file.size,
              previewUrl: null,
              status: "error",
              error: intl.formatMessage({
                id: "chat.attachTooLargeShort",
                defaultMessage: "Too large; the limit is 10 MiB",
              }),
            },
          ]);
          return;
        }
        const previewUrl =
          file.type.startsWith("image/") && typeof URL.createObjectURL === "function"
            ? URL.createObjectURL(file)
            : null;
        setAttachments((prev) => [
          ...prev,
          { key, name: file.name, size: file.size, previewUrl, status: "uploading" },
        ]);
        setIsUploading(true);
        try {
          const saved = await api.uploadBotFile(selectedBot.id, {
            filename: file.name,
            content_base64: await readFileAsBase64(file),
          });
          setAttachments((prev) =>
            prev.map((a) => (a.key === key ? { ...a, status: "ready", savedName: saved.name } : a)),
          );
        } catch (err) {
          const message = err instanceof Error ? err.message : "Failed to upload file";
          setAttachments((prev) =>
            prev.map((a) => (a.key === key ? { ...a, status: "error", error: message } : a)),
          );
        }
      }),
    );
    setIsUploading(false);
  };

  const handleSendMessage = async (event: React.SyntheticEvent): Promise<void> => {
    event.preventDefault();
    if (attachmentsUploading) {
      return;
    }
    const notes = readyAttachments.map((a) => attachmentNote(a.savedName ?? a.name));
    const text = [draft.trim(), ...notes].filter((part) => part.length > 0).join("\n");
    await sendText(text, true);
  };

  const sendText = async (trimmed: string, fromDraft: boolean): Promise<void> => {
    if (!trimmed || !selectedBot || isSending) {
      return;
    }
    setIsSending(true);
    setError(null);
    setVoiceNotice(false);
    try {
      // The first message of a new chat names it.
      const sessionId = selectedSessionId ?? (await createSession(trimmed.slice(0, 48)))?.id;
      if (!sessionId) {
        return;
      }
      const resp = await api.postMessage(sessionId, {
        content: trimmed,
        // A harness answers whatever model is named; a bot with none still needs a name.
        model: modelOf(selectedBot) || (harness?.active_id ? `harness:${harness.active_id}` : ""),
      });
      const nowIso = new Date().toISOString();
      capturedTimestampsRef.current.set(resp.message_id, nowIso);
      // A message sent while the bot works joins the run already going (the server returns its
      // id). That run keeps its place; restamping it would move all it did below this message.
      if (!runTimestampsRef.current.has(resp.run_id)) {
        runTimestampsRef.current.set(resp.run_id, nowIso);
      }
      sentRef.current.set(resp.message_id, sessionId);
      setSentCount((n) => n + 1);
      setMessages((prev) =>
        prev.some((m) => m.id === resp.message_id)
          ? prev
          : [
              ...prev,
              {
                id: resp.message_id,
                seq: resp.seq,
                role: "user",
                content: trimmed,
                tainted: false,
              },
            ],
      );
      if (fromDraft) {
        setDraft("");
        setAttachments((prev) => {
          for (const a of prev) {
            if (a.previewUrl) {
              URL.revokeObjectURL(a.previewUrl);
            }
          }
          return [];
        });
      }
      setPinnedToBottom(true);
    } catch (err: unknown) {
      setError(
        err instanceof ApiError || err instanceof Error ? err.message : "Failed to send message",
      );
    } finally {
      setIsSending(false);
    }
  };

  const handleCancelRun = React.useCallback(
    (runId: string) => {
      ws.send({ type: "cancel", run_id: runId });
      void api.cancelRun(runId).catch((err: unknown) => {
        setError(err instanceof Error ? err.message : "Failed to cancel run");
      });
    },
    [api, setError, ws],
  );

  // Build unified timeline items (persisted messages + live streamed runs)
  const sessionEvents = selectedSessionId ? eventState.sessions[selectedSessionId] : undefined;

  const messageItems = React.useRef(
    new WeakMap<MessageView, Extract<TimelineItem, { kind: "message" }>>(),
  );
  const timelineItems = React.useMemo<readonly TimelineItem[]>(() => {
    const live = (sessionEvents?.runOrder ?? []).flatMap((id) => sessionEvents?.runs[id] ?? []);
    const stored = storedRuns.session === selectedSessionId ? storedRuns.runs : [];
    const storedById = new Map(stored.map((r) => [r.run_id, r]));
    const liveIds = new Set(live.map((r) => r.runId));

    const turns: { turn: RunTurn; timestamp: string }[] = live.map((run) => ({
      turn: liveTurn(run, selectToolCalls(eventState, selectedSessionId ?? "", run.runId)),
      timestamp: getRunTimestamp(
        run.runId,
        storedById.get(run.runId)?.created_at,
        runTimestampsRef.current,
      ),
    }));
    // Steps of replies the live stream no longer holds, for instance after a restart.
    for (const run of stored) {
      // One that failed before its first step still has to say so, or the question looks ignored.
      // So does one that another model answered.
      if (
        !liveIds.has(run.run_id) &&
        (run.steps.length > 0 || run.state === "failed" || run.answered_by)
      ) {
        turns.push({
          turn: {
            runId: run.run_id,
            state: run.state,
            steps: run.steps,
            reply: run.reply ?? "",
            tainted: run.tainted,
            error: run.failure ?? null,
            answeredBy: run.answered_by ?? null,
          },
          timestamp: run.created_at,
        });
      }
    }

    // Match each rendered run turn 1-to-1 to at most one assistant message with identical reply
    // text (preferring the closest timestamp), so duplicate stored copies are hidden without
    // collapsing distinct replies that happen to have identical text.
    const matchedAssistantIds = new Set<string>();
    const nonEmptyTurns = turns.filter((entry) => entry.turn.reply.length > 0);
    if (nonEmptyTurns.length > 0) {
      const candidatesByContent = new Map<string, MessageView[]>();
      for (const message of messages) {
        if (message.role !== "assistant") {
          continue;
        }
        const bucket = candidatesByContent.get(message.content);
        if (bucket) {
          bucket.push(message);
        } else {
          candidatesByContent.set(message.content, [message]);
        }
      }
      for (const { turn, timestamp } of nonEmptyTurns) {
        const candidates = candidatesByContent.get(turn.reply);
        if (!candidates) {
          continue;
        }
        const runMs = Date.parse(timestamp);
        let bestId: string | null = null;
        let bestDiff = Number.POSITIVE_INFINITY;
        for (const message of candidates) {
          if (matchedAssistantIds.has(message.id)) {
            continue;
          }
          const msgMs = Date.parse(getMessageTimestamp(message, capturedTimestampsRef.current));
          const diff =
            Number.isFinite(msgMs) && Number.isFinite(runMs) ? Math.abs(msgMs - runMs) : 0;
          if (diff < bestDiff) {
            bestDiff = diff;
            bestId = message.id;
          }
        }
        if (bestId !== null) {
          matchedAssistantIds.add(bestId);
        }
      }
    }
    const items: TimelineItem[] = messages
      // Tool results are shown inside the run that produced them.
      .filter(
        (m) => m.role !== "tool" && (m.role !== "assistant" || !matchedAssistantIds.has(m.id)),
      )
      .map((message): TimelineItem => {
        const timestamp = getMessageTimestamp(message, capturedTimestampsRef.current);
        // The same object for the same message, so its memoised row is not redrawn by every
        // streamed update.
        const known = messageItems.current.get(message);
        if (known?.timestamp === timestamp) {
          return known;
        }
        const item: Extract<TimelineItem, { kind: "message" }> = {
          kind: "message",
          key: `msg-${message.id}`,
          message,
          timestamp,
        };
        messageItems.current.set(message, item);
        return item;
      });

    for (const { turn, timestamp } of turns) {
      // A run that began a moment before the message it answers (older handoffs were stamped
      // that way) is listed after it. Only after that first message: one sent soon after joins
      // the run while it works and belongs below what it had already done.
      const runMs = Date.parse(timestamp);
      const asked = items
        .filter(
          (i) =>
            i.kind === "message" &&
            i.message.role === "user" &&
            Date.parse(i.timestamp) >= runMs &&
            Date.parse(i.timestamp) - runMs <= 2_000,
        )
        .map((i) => Date.parse(i.timestamp));
      const fixed = asked.length > 0 ? new Date(Math.min(...asked) + 1).toISOString() : timestamp;
      items.push({ kind: "run", key: `run-${turn.runId}`, run: turn, timestamp: fixed });
    }
    return items.sort((a, b) => Date.parse(a.timestamp) - Date.parse(b.timestamp));
  }, [eventState, messages, selectedSessionId, sessionEvents, storedRuns]);

  // Follow new output while pinned to the bottom
  React.useEffect(() => {
    if (timelineEl && pinnedToBottom && timelineEl.scrollHeight > timelineEl.clientHeight) {
      timelineEl.scrollTop = timelineEl.scrollHeight;
    }
  }, [pinnedToBottom, timelineEl, timelineItems]);

  const runStateKey = timelineItems
    .map((item) => (item.kind === "run" ? `${item.run.runId}:${item.run.state}` : ""))
    .join("");
  // A task is started by a tool call, so a new call is a reason to look again.
  const toolCallCount = timelineItems.reduce(
    (n, item) => n + (item.kind === "run" ? item.run.steps.length : 0),
    0,
  );
  const activeRunId = timelineItems.reduce<string | null>(
    (found, item) => (item.kind === "run" && isRunActive(item.run.state) ? item.run.runId : found),
    null,
  );

  const activeSteps = timelineItems.reduce<readonly ActivityStep[]>(
    (found, item) => (item.kind === "run" && isRunActive(item.run.state) ? item.run.steps : found),
    [],
  );

  const handleBusyBots = React.useCallback((ids: readonly string[]) => {
    reportBusy("tasks", ids);
  }, []);
  // The live line stays a moment after the run ends, so it can fade out instead of vanishing.
  const liveStepSteps = React.useRef<readonly ActivityStep[]>([]);
  if (activeRunId !== null) {
    liveStepSteps.current = activeSteps;
  }
  const [liveStepShown, setLiveStepShown] = React.useState(false);
  React.useEffect(() => {
    if (activeRunId !== null) {
      setLiveStepShown(true);
      return;
    }
    const timer = window.setTimeout(() => {
      setLiveStepShown(false);
    }, 360);
    return () => {
      window.clearTimeout(timer);
    };
  }, [activeRunId]);

  // The message box grows with what is typed, up to a limit, then scrolls.
  React.useLayoutEffect(() => {
    const box = composerRef.current;
    if (!box) {
      return;
    }
    box.style.height = "auto";
    if (box.scrollHeight > 0) {
      box.style.height = `${String(Math.min(box.scrollHeight, 220))}px`;
    }
  }, [draft]);

  const copyLabels = React.useMemo<CopyLabels>(
    () => ({
      copy: intl.formatMessage({ id: "chat.copy", defaultMessage: "Copy" }),
      copied: intl.formatMessage({ id: "chat.copied", defaultMessage: "Copied" }),
      copyFailed: intl.formatMessage({ id: "chat.copyFailed", defaultMessage: "Couldn't copy" }),
      retry: intl.formatMessage({ id: "chat.retry", defaultMessage: "Retry" }),
      more: intl.formatMessage({ id: "chat.showMore", defaultMessage: "Show more" }),
      less: intl.formatMessage({ id: "chat.showLess", defaultMessage: "Show less" }),
    }),
    [intl],
  );
  const selectedBotId = selectedBot?.id ?? null;
  React.useEffect(() => {
    reportBusy("run", selectedBotId !== null && activeRunId !== null ? [selectedBotId] : []);
  }, [activeRunId, selectedBotId]);

  const lastRunState = timelineItems.reduce<RunStreamState["state"] | null>(
    (found, item) => (item.kind === "run" ? item.run.state : found),
    null,
  );
  const avatarMood = moodFor(lastRunState);

  // The newest items are drawn as they are, with no height estimates. Turns vary a lot in
  // height, so a windowed list built on a fixed estimate made the scroll height jump and fought
  // the user's scrolling. Off-screen rows are skipped by the browser instead
  // (`content-visibility` in the stylesheet).
  const lastUserKey = timelineItems.reduce<string | undefined>(
    (found, i) => (i.kind === "message" && i.message.role === "user" ? i.key : found),
    undefined,
  );
  const totalCount = timelineItems.length;
  const hiddenCount = Math.max(0, totalCount - shownCount);
  const visibleItems = hiddenCount > 0 ? timelineItems.slice(hiddenCount) : timelineItems;

  const handleTimelineScroll = (event: React.UIEvent<HTMLDivElement>): void => {
    const el = event.currentTarget;
    // Pinned only while the reader is at the bottom. Short content that fits is always "at
    // the bottom", so it never shows the jump button.
    setPinnedToBottom(el.scrollTop + el.clientHeight >= el.scrollHeight - 40);
  };

  const mention = mentionQuery(draft, caret);
  // In a group's conversation only its members can be named.
  const mentionable = openGroup ? bots.filter((b) => openGroup.members.includes(b.id)) : bots;
  // Members in the group's own order (the lead first).
  const groupMembers = openGroup
    ? openGroup.members.flatMap((id) => bots.filter((b) => b.id === id))
    : [];
  const mentionBots = mention
    ? mentionMatches(mentionable, selectedBot?.id, mention.query)
    : ([] as readonly BotRecord[]);
  const mentionOpen = mention !== null && mentionBots.length > 0 && !mentionClosed;
  const addressed = leadingMention(mentionable, selectedBot?.id, draft);
  const activeMention = mentionBots[Math.min(mentionIndex, mentionBots.length - 1)];
  const pickMention = (bot: BotRecord): void => {
    if (!mention) {
      return;
    }
    const done = completeMention(draft, mention, caret, bot);
    pendingCaretRef.current = done.caret;
    setDraft(done.draft);
    setCaret(done.caret);
    setMentionIndex(0);
  };
  // After a pick, the caret goes to the end of the name, not the end of the text.
  React.useLayoutEffect(() => {
    const at = pendingCaretRef.current;
    if (at !== null && composerRef.current) {
      composerRef.current.setSelectionRange(at, at);
      pendingCaretRef.current = null;
    }
  }, [draft]);

  const empty = totalCount === 0;
  // The welcome ring grows with the window (200px to 520px) and leaves room for the message box.
  const ringSize = useFitSize(200, 520);
  // Ideas for a first message; a click puts one in the message box to edit, never sends it.
  const starters = [
    intl.formatMessage({
      id: "chat.starterResearch",
      defaultMessage: "Research a topic and give me a one-page summary",
    }),
    intl.formatMessage({
      id: "chat.starterPlan",
      defaultMessage: "Plan my week from the notes in my workspace",
    }),
    intl.formatMessage({
      id: "chat.starterDraft",
      defaultMessage: "Draft an email, and show it to me before sending",
    }),
  ];
  const botName = selectedBot?.name ?? "";
  // Cards on the empty chat: the other bots to open, then ready-made bots not made yet.
  const otherBots = bots.filter((b) => b.id !== selectedBot?.id).slice(0, 4);
  const haveNames = new Set(bots.map((b) => b.name.trim().toLowerCase()));
  const newTemplates = botTemplates(intl)
    .filter((t) => !haveNames.has(t.name.toLowerCase()))
    .slice(0, Math.max(0, 4 - otherBots.length));
  // Always the newest `sendText`, so an answer goes to the chat that is open now.
  const sendTextRef = React.useRef(sendText);
  sendTextRef.current = sendText;
  React.useEffect(() => {
    registerAnswer((text) => {
      void sendTextRef.current(text, false);
    });
    return () => {
      registerAnswer(null);
    };
  }, [registerAnswer]);

  return (
    <div className="chat" data-computer={showComputer ? "open" : "closed"}>
      <section
        aria-label={intl.formatMessage({ id: "chat.title", defaultMessage: "Chat" })}
        className={`chat-main${empty ? " chat-main--empty" : ""}`}
      >
        <header className="chat-head">
          {!empty && selectedBot && openGroup ? (
            // A group's conversation is a chat with its lead, but the person opened the group:
            // name the group and show who is in it.
            <div key={openGroup.id} className="chat-head__title chat-head__title--group">
              <GlassAvatarGroup className="chat-head__avatars" max={4} size="xs" aria-hidden="true">
                {groupMembers.map((member) => (
                  <BotAvatar
                    key={member.id}
                    name={member.name}
                    config={member.config}
                    size={22}
                    mood={member.id === selectedBot.id ? avatarMood : "idle"}
                  />
                ))}
              </GlassAvatarGroup>
              <div className="chat-head__group-text">
                <h1>{openGroup.name}</h1>
                <span className="chat-head__sub">
                  <FormattedMessage
                    id="chat.groupMembers"
                    defaultMessage="{count, plural, one {# bot} other {# bots}}, led by {lead}"
                    values={{ count: groupMembers.length, lead: botName }}
                  />
                </span>
              </div>
            </div>
          ) : !empty && selectedBot ? (
            <div key={selectedBot.id} className="chat-head__title">
              <BotAvatar name={botName} config={selectedBot.config} mood={avatarMood} />
              <h1>{botName}</h1>
            </div>
          ) : (
            <div />
          )}
          <div className="chat-head__actions">
            {selectedBot && selectedSession ? (
              <Tooltip
                content={intl.formatMessage({
                  id: "conversation.open",
                  defaultMessage: "Conversation summary, notes and history",
                })}
              >
                <button
                  type="button"
                  className="icon-button"
                  aria-label={intl.formatMessage({
                    id: "conversation.open",
                    defaultMessage: "Conversation summary, notes and history",
                  })}
                  onClick={() => {
                    setShowConversation(true);
                  }}
                >
                  <History size={18} aria-hidden="true" />
                </button>
              </Tooltip>
            ) : null}
            {selectedBot ? (
              <Tooltip
                content={intl.formatMessage({
                  id: "bots.configure",
                  defaultMessage: "Configure bot",
                })}
              >
                <button
                  type="button"
                  className="icon-button"
                  aria-label={intl.formatMessage({
                    id: "bots.configure",
                    defaultMessage: "Configure bot",
                  })}
                  onClick={() => {
                    setDialog("configure");
                  }}
                >
                  <Settings2 size={18} aria-hidden="true" />
                </button>
              </Tooltip>
            ) : null}
            {hasRole(APPROVER_ROLES) ? (
              <Tooltip
                content={intl.formatMessage(
                  showComputer
                    ? { id: "chat.hideComputer", defaultMessage: "Hide computer" }
                    : { id: "chat.showComputer", defaultMessage: "Show computer" },
                )}
              >
                <button
                  type="button"
                  className="icon-button"
                  data-active={showComputer}
                  aria-label={intl.formatMessage(
                    showComputer
                      ? { id: "chat.hideComputer", defaultMessage: "Hide computer" }
                      : { id: "chat.showComputer", defaultMessage: "Show computer" },
                  )}
                  onClick={() => {
                    setShowComputer((prev) => !prev);
                  }}
                >
                  <Monitor size={18} aria-hidden="true" />
                </button>
              </Tooltip>
            ) : null}
          </div>
        </header>
        {showConversation && selectedBot && selectedSession ? (
          <ConversationPanel
            session={selectedSession}
            bot={selectedBot}
            bots={bots}
            onClose={() => {
              setShowConversation(false);
            }}
            onOpenNew={adoptSession}
            onOpenFound={openTaskSession}
          />
        ) : null}

        {wsState === "reconnecting" ? (
          <Banner variant="warning" role="status">
            <FormattedMessage
              id="chat.reconnectingBanner"
              defaultMessage="Reconnecting to real-time stream..."
            />
          </Banner>
        ) : null}
        {auditFeedback ? (
          <div className="toast" role="status">
            {auditFeedback}
          </div>
        ) : null}
        {errorMessage && dialog === null ? (
          <Banner variant="danger" role="alert">
            {errorMessage}
          </Banner>
        ) : null}

        {empty ? (
          <div className="chat-hero">
            <Constellation size={ringSize} points={140} className="chat-hero__ring">
              {selectedBot ? (
                <span className="chat-hero__avatar">
                  <BotAvatar
                    name={botName}
                    config={selectedBot.config}
                    size={Math.round(ringSize * 0.3)}
                  />
                </span>
              ) : (
                <span className="chat-hero__avatar">
                  <BrandMark size={Math.round(ringSize * 0.26)} />
                </span>
              )}
            </Constellation>
            <h1>
              {selectedBot ? (
                <FormattedMessage
                  id="chat.heroNamed"
                  defaultMessage="What should {botName} do?"
                  values={{ botName }}
                />
              ) : (
                <FormattedMessage id="chat.hero" defaultMessage="Start a conversation" />
              )}
            </h1>
            <p>
              <FormattedMessage
                id="chat.heroHint"
                defaultMessage="Ask a question, hand over a task, or mention another bot with @."
              />
            </p>
            {selectedBot ? (
              <div className="chat-hero__starters">
                {starters.map((starter) => (
                  <button
                    key={starter}
                    type="button"
                    className="chat-hero__starter"
                    onClick={() => {
                      setDraft(starter);
                      composerRef.current?.focus();
                    }}
                  >
                    {starter}
                  </button>
                ))}
              </div>
            ) : null}
            {otherBots.length + newTemplates.length > 0 ? (
              <section className="chat-hero__bots" aria-labelledby="explore-bots">
                <h2 id="explore-bots">
                  <FormattedMessage id="chat.exploreBots" defaultMessage="Explore bots" />
                </h2>
                <ul className="bot-cards">
                  {otherBots.map((bot) => (
                    <li key={bot.id}>
                      <button
                        type="button"
                        className="bot-card"
                        onClick={() => {
                          selectBot(bot.id);
                          composerRef.current?.focus();
                        }}
                      >
                        <BotAvatar name={bot.name} config={bot.config} size={40} />
                        <span className="bot-card__text">
                          <span className="bot-card__name">{bot.name}</span>
                          <span className="bot-card__about">{aboutBot(bot, modelOf(bot))}</span>
                        </span>
                      </button>
                    </li>
                  ))}
                  {newTemplates.map((t) => (
                    <li key={t.id}>
                      <button
                        type="button"
                        className="bot-card bot-card--new"
                        onClick={() => {
                          startFromTemplate(t);
                        }}
                      >
                        <BotAvatar
                          name={t.name}
                          config={{ avatar: { shape: "snowy", color: t.color } }}
                          size={40}
                        />
                        <span className="bot-card__text">
                          <span className="bot-card__name">
                            {t.name}
                            <span className="bot-card__tag">
                              <FormattedMessage id="chat.cardNew" defaultMessage="New" />
                            </span>
                          </span>
                          <span className="bot-card__about">{t.about}</span>
                        </span>
                      </button>
                    </li>
                  ))}
                </ul>
              </section>
            ) : null}
          </div>
        ) : (
          <div
            ref={setTimelineEl}
            role="log"
            aria-live="polite"
            aria-label={intl.formatMessage({
              id: "chat.timelineLabel",
              defaultMessage: "Chat timeline",
            })}
            // A scrollable log must be reachable by keyboard.
            // eslint-disable-next-line jsx-a11y/no-noninteractive-tabindex
            tabIndex={0}
            data-total-count={totalCount}
            onScroll={handleTimelineScroll}
            className="chat-timeline"
          >
            <div key={selectedSessionId ?? "new"} className="chat-column">
              {hiddenCount > 0 ? (
                <Button
                  variant="secondary"
                  size="sm"
                  onClick={() => {
                    setShownCount((n) => n + TIMELINE_PAGE);
                  }}
                >
                  {intl.formatMessage(
                    {
                      id: "chat.showEarlier",
                      defaultMessage: "Show {count} earlier messages",
                    },
                    { count: hiddenCount },
                  )}
                </Button>
              ) : null}
              {visibleItems.map((item, index) => {
                const previous = index > 0 ? visibleItems[index - 1] : undefined;
                const newDay =
                  previous === undefined ||
                  dayKey(previous.timestamp, timeZone) !== dayKey(item.timestamp, timeZone);
                const botTurn = isBotTurn(item);
                const showAuthor =
                  botTurn &&
                  selectedBot !== null &&
                  (newDay ||
                    !previous ||
                    !isBotTurn(previous) ||
                    // Otherwise this bot's words would seem to be the other bot's.
                    replyingBot(previous, bots) !== undefined);
                const author = showAuthor
                  ? { authorName: botName, authorConfig: selectedBot.config }
                  : {};
                return (
                  <React.Fragment key={item.key}>
                    {newDay ? (
                      <div className="chat-day" role="separator">
                        {intl.formatDate(item.timestamp, {
                          weekday: "long",
                          year: "numeric",
                          month: "long",
                          day: "numeric",
                          timeZone,
                        })}
                      </div>
                    ) : null}
                    {item.kind === "message" ? (
                      <TimelineMessageRow
                        {...author}
                        item={item}
                        bots={bots}
                        ownBotId={selectedBot?.id}
                        timeZone={timeZone}
                        copyLabels={
                          index >= visibleItems.length - RECENT_COPYABLE ? copyLabels : undefined
                        }
                        onRetry={
                          item.key === lastUserKey && activeRunId === null
                            ? (text) => {
                                void sendText(text, false);
                              }
                            : undefined
                        }
                      />
                    ) : (
                      <TimelineRunRow
                        {...author}
                        item={item}
                        timeZone={timeZone}
                        botId={selectedBot?.id}
                        copyLabels={
                          index >= visibleItems.length - RECENT_COPYABLE ? copyLabels : undefined
                        }
                      />
                    )}
                  </React.Fragment>
                );
              })}
            </div>
          </div>
        )}

        <div className="chat-column chat-dock">
          {!pinnedToBottom && !empty ? (
            <Tooltip
              content={intl.formatMessage({
                id: "chat.jumpToLatest",
                defaultMessage: "Jump to latest",
              })}
            >
              <button
                type="button"
                className="jump-latest"
                aria-label={intl.formatMessage({
                  id: "chat.jumpToLatest",
                  defaultMessage: "Jump to latest",
                })}
                onClick={() => {
                  setPinnedToBottom(true);
                }}
              >
                <ArrowDown size={16} aria-hidden="true" />
              </button>
            </Tooltip>
          ) : null}
          <ModelKeyNudge />
          {sessionEvents?.errors.map((e) => (
            <Banner key={`${e.runId}-${String(e.eventSeq)}`} variant="danger" role="alert">
              {e.message}
            </Banner>
          ))}
          {selectedSessionId ? (
            <>
              <InlineApprovals
                sessionId={selectedSessionId}
                refreshKey={runStateKey}
                extraRunIds={taskRunIds}
              />
              <BackgroundTasks
                sessionId={selectedSessionId}
                refreshKey={`${runStateKey}:${String(toolCallCount)}:${String(sentCount)}`}
                onFinished={handleTaskFinished}
                onTasks={setTaskRunIds}
                onBusyBots={handleBusyBots}
                onOpenSession={openTaskSession}
              />
            </>
          ) : null}
          {voiceNotice ? (
            <Banner variant="info" role="status">
              <FormattedMessage
                id="chat.voiceTranscriptInserted"
                defaultMessage="Voice transcript inserted into draft. Review before sending."
              />
            </Banner>
          ) : null}

          {liveStepShown && selectedBot ? (
            <LiveStep
              steps={liveStepSteps.current}
              leaving={activeRunId === null}
              avatar={<BotAvatar name={botName} config={selectedBot.config} mood="working" />}
              onStop={() => {
                if (activeRunId) {
                  handleCancelRun(activeRunId);
                }
              }}
            />
          ) : null}

          <form className="composer" onSubmit={(e) => void handleSendMessage(e)}>
            {selectedBot ? <PeekOwl draft={draft} /> : null}
            <ComposerAttachments items={attachments} onRemove={removeAttachment} />
            {mentionOpen ? (
              <MentionMenu
                id="mention-menu"
                bots={mentionBots}
                activeIndex={Math.min(mentionIndex, mentionBots.length - 1)}
                onPick={pickMention}
              />
            ) : null}
            <textarea
              ref={composerRef}
              rows={2}
              value={draft}
              {...(mentionOpen
                ? {
                    role: "combobox",
                    "aria-expanded": true,
                    "aria-controls": "mention-menu",
                    "aria-autocomplete": "list" as const,
                    "aria-activedescendant": `mention-menu-${String(
                      Math.min(mentionIndex, mentionBots.length - 1),
                    )}`,
                  }
                : {})}
              aria-label={intl.formatMessage({
                id: "chat.inputLabel",
                defaultMessage: "Message input",
              })}
              placeholder={intl.formatMessage(
                { id: "chat.inputPlaceholder", defaultMessage: "Send a message to {botName}..." },
                { botName: selectedBot?.name ?? "bot" },
              )}
              disabled={!selectedBot || isSending}
              onChange={(e) => {
                setDraft(e.target.value);
                setCaret(e.target.selectionStart);
                setMentionClosed(false);
                setMentionIndex(0);
              }}
              onSelect={(e) => {
                setCaret(e.currentTarget.selectionStart);
              }}
              onKeyDown={(e) => {
                if (mentionOpen && !e.nativeEvent.isComposing) {
                  if (e.key === "ArrowDown" || e.key === "ArrowUp") {
                    e.preventDefault();
                    const step = e.key === "ArrowDown" ? 1 : -1;
                    setMentionIndex((i) => (i + step + mentionBots.length) % mentionBots.length);
                    return;
                  }
                  if ((e.key === "Enter" && !e.shiftKey) || e.key === "Tab") {
                    e.preventDefault();
                    if (activeMention) {
                      pickMention(activeMention);
                    }
                    return;
                  }
                  if (e.key === "Escape") {
                    e.preventDefault();
                    setMentionClosed(true);
                    return;
                  }
                }
                if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
                  e.preventDefault();
                  e.currentTarget.form?.requestSubmit();
                }
              }}
            />
            <div className="composer__row">
              <div className="composer__to">
                {selectedBot && harness?.name ? (
                  <AppLink
                    to="/settings?section=models"
                    className="composer__chip"
                    data-testid="composer-harness"
                    aria-label={intl.formatMessage(
                      {
                        id: "chat.harnessAnswers",
                        defaultMessage: "{name} answers here. Change it in Settings",
                      },
                      { name: harness.name },
                    )}
                  >
                    <span>{harness.name}</span>
                    <ChevronDown size={12} aria-hidden="true" />
                  </AppLink>
                ) : selectedBot ? (
                  <button
                    type="button"
                    className="composer__chip"
                    aria-label={intl.formatMessage(
                      { id: "chat.changeModel", defaultMessage: "Model: {model}. Change it" },
                      { model: modelOf(selectedBot) },
                    )}
                    onClick={() => {
                      setDialog("configure");
                    }}
                  >
                    <span>{modelOf(selectedBot)}</span>
                    <ChevronDown size={12} aria-hidden="true" />
                  </button>
                ) : (
                  <span />
                )}
                {selectedBot ? (
                  <FlightPicker
                    botId={selectedBot.id}
                    botName={selectedBot.name}
                    codingAgent={Boolean(harness?.name)}
                  />
                ) : null}
                {addressed ? <MentionChip bot={addressed.bot} /> : null}
              </div>
              <div className="composer__buttons">
                <input
                  ref={fileInputRef}
                  type="file"
                  multiple
                  hidden
                  aria-label={intl.formatMessage({
                    id: "chat.attachFile",
                    defaultMessage: "Attach a file",
                  })}
                  onChange={(e) => void handleAttach(e)}
                />
                <Tooltip
                  content={intl.formatMessage({
                    id: "chat.attachButton",
                    defaultMessage: "Add a file",
                  })}
                >
                  <button
                    type="button"
                    className="round-button round-button--quiet"
                    aria-label={intl.formatMessage({
                      id: "chat.attachButton",
                      defaultMessage: "Add a file",
                    })}
                    disabled={!selectedBot || isSending || isUploading}
                    onClick={() => fileInputRef.current?.click()}
                  >
                    <Plus size={16} aria-hidden="true" />
                  </button>
                </Tooltip>
                {activeRunId ? (
                  <Tooltip
                    content={intl.formatMessage({
                      id: "chat.cancelRun",
                      defaultMessage: "Cancel run",
                    })}
                  >
                    <button
                      type="button"
                      className="round-button chat-stop-btn"
                      aria-label={intl.formatMessage({
                        id: "chat.cancelRun",
                        defaultMessage: "Cancel run",
                      })}
                      onClick={() => {
                        handleCancelRun(activeRunId);
                      }}
                    >
                      <Square size={14} aria-hidden="true" />
                    </button>
                  </Tooltip>
                ) : null}
                <Tooltip content={intl.formatMessage({ id: "chat.send", defaultMessage: "Send" })}>
                  <button
                    type="submit"
                    className="round-button"
                    aria-label={intl.formatMessage({ id: "chat.send", defaultMessage: "Send" })}
                    disabled={
                      !selectedBot ||
                      isSending ||
                      attachmentsUploading ||
                      (draft.trim().length === 0 && readyAttachments.length === 0)
                    }
                  >
                    <ArrowUp size={18} aria-hidden="true" />
                  </button>
                </Tooltip>
              </div>
            </div>
          </form>
        </div>
      </section>

      {showComputer ? (
        <aside
          ref={revealOnPhone}
          className="chat-computer"
          aria-label={intl.formatMessage({ id: "chat.computerLabel", defaultMessage: "Computer" })}
        >
          <React.Suspense
            fallback={
              <p role="status">
                <FormattedMessage id="common.loading" defaultMessage="Loading..." />
              </p>
            }
          >
            <LazyComputerPanel
              key={selectedBot?.id ?? "none"}
              embedded
              {...(selectedBot ? { sandboxId: selectedBot.id, botName: selectedBot.name } : {})}
            />
          </React.Suspense>
          {advancedMode ? (
            <AppLink className="chat-computer__settings" to="/liveview" data-testid="open-liveview">
              <MonitorPlay size={14} aria-hidden="true" />
              <FormattedMessage id="chat.openLiveView" defaultMessage="Open Live View" />
            </AppLink>
          ) : null}
          {selectedBot ? (
            <AppLink className="chat-computer__settings" to="/settings?section=computers">
              <Settings2 size={14} aria-hidden="true" />
              <FormattedMessage
                id="chat.computerSettings"
                defaultMessage="Browser and site access settings"
              />
            </AppLink>
          ) : null}
        </aside>
      ) : null}
    </div>
  );
}
