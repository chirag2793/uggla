import { ComputerCard } from "./ComputerCard";
import { controlState, livePhase, screenChoice, type LivePhase } from "./liveState";
import {
  imageIsBlack,
  decodeScreenFrame,
  fitContain,
  onPicture,
  toScreenPoint,
  wheelPixels,
  type ScreenFrame,
  type ScreenSource,
} from "./screenFrame";
import { terminalSpans } from "./terminalText";
import * as React from "react";
import { Activity, Hand, LoaderCircle, Maximize2, Minimize2, MonitorOff, Moon } from "lucide-react";
import { FormattedMessage, useIntl } from "react-intl";
import { ApiError } from "../../api/client";
import type { BotFileRecord, StreamClientMessage, StreamServerMessage } from "../../api/types";
import type { WebSocketFactory, WebSocketLike } from "../../api/wsClient";
import {
  Badge,
  Banner,
  Button,
  Card,
  Input,
  Select,
  Tabs,
  TabsContent,
  TabsList,
  TabsTrigger,
} from "../../components/ui";
import { formatExplicitTimestamp } from "../../i18n";
import { startVisibleInterval } from "../../state/polling";
import { useUgglaApp } from "../../state/sessionStore";

export type LiveViewTransportKind = "ws-png" | "novnc" | "webrtc";

export interface LiveViewAdapterCallbacks {
  /** A screen frame, labelled with what it shows: the browser page or the whole desktop. */
  readonly onScreenFrame: (frame: ScreenFrame) => void;
  readonly onStatusLine?: (text: string) => void;
  readonly onTerminalOutput: (sessionId: string, text: string) => void;
  readonly onConnectionChange: (state: "connecting" | "connected" | "disconnected") => void;
  readonly onError: (message: string) => void;
}

export interface LiveViewAdapter {
  readonly transport: LiveViewTransportKind;
  connect(): void;
  disconnect(): void;
  sendPointer(x: number, y: number, button: number): boolean;
  sendKey(key: string, pressed: boolean): boolean;
  sendScroll?(dx: number, dy: number): boolean;
  /** Which screen to watch: the desktop, the browser page, or `null` for the server's pick. */
  sendShowScreen?(source: ScreenSource | null): boolean;
  sendTerminalInput(sessionId: string, data: number[]): boolean;
  attachExternalSurface?(container: HTMLElement): () => void;
}

export interface LiveViewStreamAdapterOptions {
  readonly sandboxId: string;
  readonly transport: LiveViewTransportKind;
  readonly callbacks: LiveViewAdapterCallbacks;
  readonly webSocketFactory?: WebSocketFactory;
  /** Rendered beside the chat: use a subordinate heading. */
  readonly embedded?: boolean;
  /** The screen the person chose earlier, asked for again when the socket opens. */
  readonly screen?: ScreenSource | null;
}

export type LiveViewStreamAdapterFactory = (
  options: LiveViewStreamAdapterOptions,
) => LiveViewAdapter;

export interface LiveViewPanelProps {
  readonly sandboxId?: string;
  /** The bot whose computer this is, shown instead of the raw sandbox id. */
  readonly botName?: string;
  readonly botId?: string;
  readonly runId?: string;
  readonly helpReason?: string | null;
  readonly onHelpResolved?: () => void;
  readonly terminalSessionId?: string;
  readonly defaultTransport?: LiveViewTransportKind;
  readonly streamAdapterFactory?: LiveViewStreamAdapterFactory;
  readonly webSocketFactory?: WebSocketFactory;
  /** Rendered beside the chat: use a subordinate heading. */
  readonly embedded?: boolean;
}

interface ActiveLeaseView {
  readonly leaseId: string;
  readonly sandboxId: string;
  readonly holderSubject: string;
  readonly expiresAt: string;
}

const WS_READY_STATE_OPEN = 1;
const DEFAULT_SANDBOX_ID = "default-sandbox";
const DEFAULT_TERMINAL_SESSION_ID = "00000000-0000-0000-0000-000000000001";
const TERMINAL_BUFFER_MAX_CHARS = 32_768;

function resolveWsEndpoint(path: string): string {
  const normalizedPath = path.startsWith("/") ? path : `/${path}`;
  if (typeof globalThis.location !== "undefined") {
    const loc = globalThis.location;
    const proto = loc.protocol === "https:" ? "wss:" : "ws:";
    return `${proto}//${loc.host}${normalizedPath}`;
  }
  return `ws://127.0.0.1:8080${normalizedPath}`;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function parseStreamServerMessage(raw: unknown): StreamServerMessage | null {
  if (typeof raw !== "string") {
    return null;
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return null;
  }
  if (!isRecord(parsed) || typeof parsed["type"] !== "string") {
    return null;
  }
  switch (parsed["type"]) {
    case "pong":
      return { type: "pong" };
    case "status_line": {
      const text = parsed["text"];
      if (typeof text !== "string") {
        return null;
      }
      return { type: "status_line", text };
    }
    case "terminal_output": {
      const sessionId = parsed["session_id"];
      const data = parsed["data"];
      if (
        typeof sessionId !== "string" ||
        !Array.isArray(data) ||
        !data.every((n) => typeof n === "number")
      ) {
        return null;
      }
      return { type: "terminal_output", session_id: sessionId, data };
    }
    case "error": {
      const message = parsed["message"];
      if (typeof message !== "string") {
        return null;
      }
      return { type: "error", message };
    }
    default:
      return null;
  }
}

function bytesToDataUrl(bytes: Uint8Array, mimeType: string): string {
  if (typeof URL !== "undefined" && typeof URL.createObjectURL === "function") {
    const copy = new Uint8Array(bytes.byteLength);
    copy.set(bytes);
    return URL.createObjectURL(new Blob([copy], { type: mimeType }));
  }
  let binary = "";
  for (let i = 0; i < bytes.length; i += 1) {
    binary += String.fromCharCode(bytes[i] ?? 0);
  }
  return `data:${mimeType};base64,${btoa(binary)}`;
}

function extractContestedHolder(errorMessage: string): string {
  const controlledMatch = /controlled by\s+([^\s.,()]+)/i.exec(errorMessage);
  if (controlledMatch?.[1]) {
    return controlledMatch[1];
  }
  const heldMatch = /held by\s+([^\s.,()]+)/i.exec(errorMessage);
  if (heldMatch?.[1]) {
    return heldMatch[1];
  }
  return errorMessage;
}

export function createDefaultLiveViewAdapter({
  sandboxId,
  transport,
  callbacks,
  webSocketFactory,
  screen = null,
}: LiveViewStreamAdapterOptions): LiveViewAdapter {
  const factory: WebSocketFactory =
    webSocketFactory ?? ((url: string) => new WebSocket(url) as unknown as WebSocketLike);
  const decoder = new TextDecoder();

  let streamSocket: WebSocketLike | null = null;
  let terminalSocket: WebSocketLike | null = null;
  let wantedScreen: ScreenSource | null = screen;

  const sendOnSocket = (sock: WebSocketLike | null, msg: StreamClientMessage): boolean => {
    if (!sock || sock.readyState !== WS_READY_STATE_OPEN) {
      return false;
    }
    try {
      sock.send(JSON.stringify(msg));
      return true;
    } catch {
      return false;
    }
  };

  const handleServerData = (raw: unknown): void => {
    // Screen frames are binary; everything else is JSON text.
    if (raw instanceof ArrayBuffer || ArrayBuffer.isView(raw)) {
      const frame = decodeScreenFrame(raw);
      if (frame) {
        callbacks.onScreenFrame(frame);
      }
      return;
    }
    if (typeof Blob !== "undefined" && raw instanceof Blob) {
      void raw.arrayBuffer().then(handleServerData);
      return;
    }
    const msg = parseStreamServerMessage(raw);
    if (!msg) {
      if (typeof raw === "string") {
        callbacks.onTerminalOutput(DEFAULT_TERMINAL_SESSION_ID, raw);
      }
      return;
    }
    switch (msg.type) {
      case "status_line":
        callbacks.onStatusLine?.(msg.text);
        break;
      case "terminal_output":
        callbacks.onTerminalOutput(msg.session_id, decoder.decode(Uint8Array.from(msg.data)));
        break;
      case "error":
        callbacks.onError(msg.message);
        break;
      case "pong":
        break;
    }
  };

  return {
    transport,
    connect(): void {
      callbacks.onConnectionChange("connecting");
      const encodedId = encodeURIComponent(sandboxId);
      const streamUrl = resolveWsEndpoint(`/v1/sandboxes/${encodedId}/stream`);
      const terminalUrl = resolveWsEndpoint(`/v1/sandboxes/${encodedId}/terminal`);

      const sSock = factory(streamUrl);
      sSock.binaryType = "arraybuffer";
      streamSocket = sSock;
      sSock.onopen = () => {
        if (streamSocket === sSock) {
          if (wantedScreen !== null) {
            sendOnSocket(sSock, { type: "show_screen", source: wantedScreen });
          }
          callbacks.onConnectionChange("connected");
        }
      };
      sSock.onmessage = (evt) => {
        if (streamSocket === sSock) {
          handleServerData(evt.data);
        }
      };
      sSock.onerror = () => {
        if (streamSocket === sSock) {
          callbacks.onError("Live view stream socket error");
        }
      };
      sSock.onclose = () => {
        if (streamSocket === sSock) {
          streamSocket = null;
          callbacks.onConnectionChange("disconnected");
        }
      };

      const tSock = factory(terminalUrl);
      terminalSocket = tSock;
      tSock.onmessage = (evt) => {
        if (terminalSocket === tSock) {
          handleServerData(evt.data);
        }
      };
      tSock.onerror = () => {
        if (terminalSocket === tSock) {
          callbacks.onError("Sandbox terminal socket error");
        }
      };
      tSock.onclose = () => {
        if (terminalSocket === tSock) {
          terminalSocket = null;
        }
      };
    },
    disconnect(): void {
      if (streamSocket) {
        sendOnSocket(streamSocket, { type: "close" });
        streamSocket.close(1000, "client_disconnect");
        streamSocket = null;
      }
      if (terminalSocket) {
        sendOnSocket(terminalSocket, { type: "close" });
        terminalSocket.close(1000, "client_disconnect");
        terminalSocket = null;
      }
      callbacks.onConnectionChange("disconnected");
    },
    sendPointer(x: number, y: number, button: number): boolean {
      return sendOnSocket(streamSocket, { type: "pointer", x, y, button });
    },
    sendKey(key: string, pressed: boolean): boolean {
      return sendOnSocket(streamSocket, { type: "key", key, pressed });
    },
    sendScroll(dx: number, dy: number): boolean {
      return sendOnSocket(streamSocket, { type: "scroll", dx, dy });
    },
    sendShowScreen(source: ScreenSource | null): boolean {
      wantedScreen = source;
      return sendOnSocket(streamSocket, { type: "show_screen", source });
    },
    sendTerminalInput(sessionId: string, data: number[]): boolean {
      if (sendOnSocket(terminalSocket, { type: "terminal_input", session_id: sessionId, data })) {
        return true;
      }
      return sendOnSocket(streamSocket, { type: "terminal_input", session_id: sessionId, data });
    },
  };
}

function LeaseCountdownText({
  expiresAt,
  timeZone,
}: {
  readonly expiresAt: string;
  readonly timeZone: string;
}): React.ReactElement {
  const intl = useIntl();
  const [nowMs, setNowMs] = React.useState<number>(() => Date.now());
  React.useEffect(() => {
    setNowMs(Date.now());
    return startVisibleInterval(
      () => {
        setNowMs(Date.now());
      },
      1000,
      true,
    );
  }, [expiresAt]);
  const expiresAtMs = Date.parse(expiresAt);
  const remainingSeconds = Number.isFinite(expiresAtMs)
    ? Math.max(0, Math.ceil((expiresAtMs - nowMs) / 1000))
    : 0;
  const formattedExpiry = formatExplicitTimestamp(expiresAt, timeZone);
  return (
    <>
      {intl.formatMessage(
        {
          id: "liveview.holdingControlUntil",
          defaultMessage: "You hold control until {expiresAt} ({remainingSeconds}s remaining)",
        },
        { expiresAt: formattedExpiry, remainingSeconds },
      )}
    </>
  );
}

export function LiveViewPanel({
  sandboxId: initialSandboxId,
  botName,
  botId,
  runId,
  helpReason: initialHelpReason = null,
  onHelpResolved,
  terminalSessionId = DEFAULT_TERMINAL_SESSION_ID,
  defaultTransport = "ws-png",
  streamAdapterFactory,
  webSocketFactory,
  embedded = false,
}: LiveViewPanelProps): React.ReactElement {
  const intl = useIntl();
  const Heading = embedded ? "h2" : "h1";
  const { api, ws, session, timeZone } = useUgglaApp();

  const [sandboxId, setSandboxId] = React.useState<string>(initialSandboxId ?? DEFAULT_SANDBOX_ID);
  const [transport, setTransport] = React.useState<LiveViewTransportKind>(defaultTransport);
  // Bumped when the computer wakes, so the screen and terminal connect afresh.
  const [reconnects, setReconnects] = React.useState(0);
  const [connectionState, setConnectionState] = React.useState<
    "connecting" | "connected" | "disconnected"
  >("disconnected");

  const [lease, setLease] = React.useState<ActiveLeaseView | null>(null);
  const [contestedBy, setContestedBy] = React.useState<string | null>(null);
  const [leaseExpiredNotice, setLeaseExpiredNotice] = React.useState<boolean>(false);
  const [leaseError, setLeaseError] = React.useState<string | null>(null);
  const [isLeasePending, setIsLeasePending] = React.useState<boolean>(false);
  const [expiredNowMs, setExpiredNowMs] = React.useState<number>(() => Date.now());

  const [frameSrc, setFrameSrc] = React.useState<string | null>(null);
  const [screenSource, setScreenSource] = React.useState<ScreenSource | null>(null);
  // The computer sends a one-pixel placeholder until a browser page is open; that is not a
  // picture of anything.
  const [frameBlank, setFrameBlank] = React.useState(false);
  const [frameBlack, setFrameBlack] = React.useState(false);
  const previousObjectUrlRef = React.useRef<string | null>(null);
  const externalSurfaceRef = React.useRef<HTMLDivElement | null>(null);
  // The remote screen element, kept in state so key capture attaches when the Screen tab mounts.
  const [surfaceEl, setSurfaceEl] = React.useState<HTMLDivElement | null>(null);
  const setSurface = React.useCallback((el: HTMLDivElement | null) => {
    externalSurfaceRef.current = el;
    setSurfaceEl(el);
  }, []);
  const [surfaceFocused, setSurfaceFocused] = React.useState(false);
  // The screen with its switch and control bar, which full screen enlarges to fill the monitor.
  const stageRef = React.useRef<HTMLDivElement | null>(null);
  const [fullScreen, setFullScreen] = React.useState(false);
  const fullScreenSupported = typeof document !== "undefined" && document.fullscreenEnabled;
  // Keys pressed on the remote screen and not yet let go, so leaving it never leaves one held.
  const heldKeysRef = React.useRef<Set<string>>(new Set());
  const handBackRef = React.useRef<HTMLButtonElement | null>(null);
  // The screen the person chose with the Desktop/Browser switch; null until they choose.
  const [wantedScreen, setWantedScreen] = React.useState<ScreenSource | null>(null);
  const wantedScreenRef = React.useRef<ScreenSource | null>(null);
  wantedScreenRef.current = wantedScreen;
  const screenImageRef = React.useRef<HTMLImageElement | null>(null);
  const adapterRef = React.useRef<LiveViewAdapter | null>(null);

  const [terminalBuffer, setTerminalBuffer] = React.useState<string>("");
  const [terminalCommand, setTerminalCommand] = React.useState<string>("");
  const [statusLine, setStatusLine] = React.useState<string | null>(null);
  const [computerState, setComputerState] = React.useState<string | null>(null);
  const [helpReason, setHelpReason] = React.useState<string | null>(initialHelpReason);
  const [botFiles, setBotFiles] = React.useState<readonly BotFileRecord[]>([]);
  const [uploadFilename, setUploadFilename] = React.useState<string>("");
  const [uploadContent, setUploadContent] = React.useState<string>("");

  React.useEffect(() => {
    setHelpReason(initialHelpReason);
  }, [initialHelpReason]);

  React.useEffect(() => {
    if (!botId) {
      return;
    }
    let cancelled = false;
    void api
      .listBotFiles(botId)
      .then((files) => {
        if (!cancelled) {
          setBotFiles(files);
        }
      })
      .catch(() => {
        // Optional refresh; ignored when offline or unauthenticated in isolated unit tests.
      });
    return () => {
      cancelled = true;
    };
  }, [api, botId]);

  React.useEffect(() => {
    if (initialSandboxId !== undefined) {
      setSandboxId(initialSandboxId);
    }
  }, [initialSandboxId]);

  // Fire once when the lease expires instead of re-rendering the full video/terminal panel every tick.
  React.useEffect(() => {
    if (!lease) {
      return;
    }
    const deadline = Date.parse(lease.expiresAt);
    const now = Date.now();
    setExpiredNowMs(now);
    if (!Number.isFinite(deadline)) {
      return;
    }
    const remaining = deadline - now;
    if (remaining <= 0) {
      return;
    }
    const timer = window.setTimeout(() => {
      setExpiredNowMs(Date.now());
    }, remaining);
    return () => {
      window.clearTimeout(timer);
    };
  }, [lease]);

  const expiresAtMs = lease ? Date.parse(lease.expiresAt) : Number.NaN;
  const isUnexpired = lease !== null && Number.isFinite(expiresAtMs) && expiresAtMs > expiredNowMs;
  const isHeldByCurrentUser =
    lease !== null && (session?.subject_id ? lease.holderSubject === session.subject_id : true);
  const hasActiveLease = isUnexpired && isHeldByCurrentUser && contestedBy === null;

  const hasActiveLeaseRef = React.useRef<boolean>(hasActiveLease);
  hasActiveLeaseRef.current = hasActiveLease;

  // Automatically disable input capture when lease expires
  React.useEffect(() => {
    if (lease && isHeldByCurrentUser && !isUnexpired) {
      setLease(null);
      setLeaseExpiredNotice(true);
    }
  }, [isHeldByCurrentUser, isUnexpired, lease]);

  // Listen to WS lease_state updates
  React.useEffect(() => {
    return ws.onFrame((frame) => {
      if (!("lease_state" in frame)) {
        return;
      }
      const ls = frame.lease_state;
      if (ls.sandbox_id !== sandboxId) {
        return;
      }
      if (ls.lease_id === null) {
        setLease(null);
        setContestedBy(null);
        return;
      }
      const currentSubject = session?.subject_id;
      if (currentSubject && ls.holder_subject && ls.holder_subject !== currentSubject) {
        setLease(null);
        setContestedBy(ls.holder_subject);
        return;
      }
      if (ls.expires_at) {
        setContestedBy(null);
        setLeaseExpiredNotice(false);
        setLease({
          leaseId: ls.lease_id,
          sandboxId: ls.sandbox_id,
          holderSubject: ls.holder_subject ?? currentSubject ?? "operator",
          expiresAt: ls.expires_at,
        });
      }
    });
  }, [sandboxId, session?.subject_id, ws]);

  // Connect LiveView + Terminal adapter
  React.useEffect(() => {
    const callbacks: LiveViewAdapterCallbacks = {
      onScreenFrame(frame: ScreenFrame) {
        const nextUrl = bytesToDataUrl(frame.image, frame.mimeType);
        setScreenSource(frame.source);
        if (
          previousObjectUrlRef.current &&
          previousObjectUrlRef.current.startsWith("blob:") &&
          typeof URL !== "undefined" &&
          typeof URL.revokeObjectURL === "function"
        ) {
          URL.revokeObjectURL(previousObjectUrlRef.current);
        }
        previousObjectUrlRef.current = nextUrl;
        setFrameSrc(nextUrl);
      },
      onTerminalOutput(_sid: string, text: string) {
        setTerminalBuffer((prev) => {
          const combined = prev + text;
          return combined.length > TERMINAL_BUFFER_MAX_CHARS
            ? combined.slice(combined.length - TERMINAL_BUFFER_MAX_CHARS)
            : combined;
        });
      },
      onConnectionChange(state) {
        setConnectionState(state);
      },
      onError(message) {
        setLeaseError(message);
      },
      onStatusLine(text) {
        setStatusLine(text);
      },
    };

    const adapter = streamAdapterFactory
      ? streamAdapterFactory({
          sandboxId,
          transport,
          callbacks,
          screen: wantedScreenRef.current,
          ...(webSocketFactory ? { webSocketFactory } : {}),
        })
      : createDefaultLiveViewAdapter({
          sandboxId,
          transport,
          callbacks,
          screen: wantedScreenRef.current,
          ...(webSocketFactory ? { webSocketFactory } : {}),
        });

    adapterRef.current = adapter;
    adapter.connect();

    let detachExternal: (() => void) | undefined;
    if (adapter.attachExternalSurface && externalSurfaceRef.current) {
      detachExternal = adapter.attachExternalSurface(externalSurfaceRef.current);
    }

    return () => {
      detachExternal?.();
      adapter.disconnect();
      adapterRef.current = null;
      if (
        previousObjectUrlRef.current &&
        previousObjectUrlRef.current.startsWith("blob:") &&
        typeof URL !== "undefined" &&
        typeof URL.revokeObjectURL === "function"
      ) {
        URL.revokeObjectURL(previousObjectUrlRef.current);
        previousObjectUrlRef.current = null;
      }
    };
  }, [sandboxId, streamAdapterFactory, transport, webSocketFactory, reconnects]);

  const handleTakeControl = async (): Promise<void> => {
    setIsLeasePending(true);
    setLeaseError(null);
    setLeaseExpiredNotice(false);
    try {
      const record = await api.acquireLease(sandboxId);
      const currentSubject = session?.subject_id;
      if (currentSubject && record.holder_subject !== currentSubject) {
        setLease(null);
        setContestedBy(record.holder_subject);
        return;
      }
      setContestedBy(null);
      setLease({
        leaseId: record.id,
        sandboxId: record.sandbox_id,
        holderSubject: record.holder_subject,
        expiresAt: record.expires_at,
      });
    } catch (err: unknown) {
      if (err instanceof ApiError && err.status === 409) {
        const holder = extractContestedHolder(err.message);
        setLease(null);
        setContestedBy(holder);
        setLeaseError(err.message);
      } else {
        setLeaseError(err instanceof Error ? err.message : "Failed to acquire control lease");
      }
    } finally {
      setIsLeasePending(false);
    }
  };

  const handleHandBack = async (): Promise<void> => {
    if (!lease) {
      return;
    }
    setIsLeasePending(true);
    setLeaseError(null);
    try {
      await api.releaseLease(sandboxId, lease.leaseId);
      setLease(null);
      setContestedBy(null);
      setLeaseExpiredNotice(false);
    } catch (err: unknown) {
      setLeaseError(err instanceof Error ? err.message : "Failed to release control lease");
    } finally {
      setIsLeasePending(false);
    }
  };

  const handleCanvasMouseDown = (event: React.MouseEvent<HTMLDivElement>): void => {
    if (!hasActiveLeaseRef.current) {
      return;
    }
    // Scale the click from the picture as shown to the remote screen's own pixels, so it lands
    // where the person pointed however small Live View draws the screen.
    const img = screenImageRef.current;
    if (img && img.naturalWidth > 1) {
      // The picture keeps its shape inside its box, so bars may sit beside it: clicks there are
      // not on the remote screen.
      const drawn = fitContain(img.getBoundingClientRect(), img.naturalWidth, img.naturalHeight);
      if (!onPicture(event.clientX, event.clientY, drawn)) {
        return;
      }
      const point = toScreenPoint(
        event.clientX,
        event.clientY,
        drawn,
        img.naturalWidth,
        img.naturalHeight,
      );
      if (point) {
        adapterRef.current?.sendPointer(point.x, point.y, event.button);
        return;
      }
    }
    const rect = event.currentTarget.getBoundingClientRect();
    const x = Math.max(0, Math.round(event.clientX - rect.left));
    const y = Math.max(0, Math.round(event.clientY - rect.top));
    adapterRef.current?.sendPointer(x, y, event.button);
  };

  const handleCanvasContextMenu = (event: React.MouseEvent<HTMLDivElement>): void => {
    // A right-click is sent to the remote screen; the local menu would cover it.
    if (hasActiveLeaseRef.current) {
      event.preventDefault();
    }
  };

  const handleCanvasWheel = (event: React.WheelEvent<HTMLDivElement>): void => {
    if (!hasActiveLeaseRef.current) {
      return;
    }
    const { dx, dy } = wheelPixels(event.deltaX, event.deltaY, event.deltaMode);
    adapterRef.current?.sendScroll?.(dx, dy);
  };

  const handleResolveHelp = async (): Promise<void> => {
    if (!runId) {
      return;
    }
    try {
      await api.resolveRunHelp(runId, { accept: true });
      setHelpReason(null);
      onHelpResolved?.();
    } catch (err) {
      setLeaseError(err instanceof ApiError ? err.message : "Failed to hand back");
    }
  };

  const handleUploadFile = async (event: React.SyntheticEvent<HTMLFormElement>): Promise<void> => {
    event.preventDefault();
    const targetBotId = botId ?? sandboxId;
    if (!uploadFilename.trim()) {
      return;
    }
    const bytes = new TextEncoder().encode(uploadContent);
    let binary = "";
    for (const b of bytes) {
      binary += String.fromCharCode(b);
    }
    try {
      const created = await api.uploadBotFile(targetBotId, {
        filename: uploadFilename.trim(),
        content_base64: btoa(binary),
        ...(runId ? { run_id: runId } : {}),
      });
      setBotFiles((prev) => [...prev, created]);
      setUploadFilename("");
      setUploadContent("");
    } catch (err) {
      setLeaseError(err instanceof ApiError ? err.message : "Failed to upload file");
    }
  };

  const releaseHeldKeys = React.useCallback((): void => {
    const held = heldKeysRef.current;
    for (const key of Array.from(held).reverse()) {
      adapterRef.current?.sendKey(key, false);
    }
    held.clear();
  }, []);

  // While in control, keys typed on the remote screen go to the bot computer and nowhere else:
  // not to this page's shortcuts (the command palette, tab lists), and not to the browser's own
  // Tab or Backspace. Listening on the element itself and stopping the event there keeps it from
  // ever reaching React's root or the window. Escape is the one key kept: it hands the keyboard
  // back to the page and moves focus to "Done, hand back".
  React.useEffect(() => {
    if (!surfaceEl || !hasActiveLease) {
      return;
    }
    const onKeyDown = (event: KeyboardEvent): void => {
      event.stopPropagation();
      if (!hasActiveLeaseRef.current) {
        return;
      }
      event.preventDefault();
      if (event.key === "Escape") {
        // "Done, hand back" is outside the full-screen area, so leave full screen to reach it,
        // and move there once the browser has left (it moves focus itself while leaving).
        if (document.fullscreenElement) {
          void document
            .exitFullscreen()
            .catch(() => undefined)
            .then(() => {
              handBackRef.current?.focus();
            });
          return;
        }
        handBackRef.current?.focus();
        return;
      }
      heldKeysRef.current.add(event.key);
      adapterRef.current?.sendKey(event.key, true);
    };
    const onKeyUp = (event: KeyboardEvent): void => {
      event.stopPropagation();
      if (!hasActiveLeaseRef.current || event.key === "Escape") {
        return;
      }
      event.preventDefault();
      heldKeysRef.current.delete(event.key);
      adapterRef.current?.sendKey(event.key, false);
    };
    surfaceEl.addEventListener("keydown", onKeyDown);
    surfaceEl.addEventListener("keyup", onKeyUp);
    return () => {
      surfaceEl.removeEventListener("keydown", onKeyDown);
      surfaceEl.removeEventListener("keyup", onKeyUp);
    };
  }, [surfaceEl, hasActiveLease]);

  // Follows the browser, which also leaves full screen on its own Escape or F11.
  React.useEffect(() => {
    const onChange = (): void => {
      setFullScreen(
        document.fullscreenElement !== null && document.fullscreenElement === stageRef.current,
      );
    };
    document.addEventListener("fullscreenchange", onChange);
    return () => {
      document.removeEventListener("fullscreenchange", onChange);
    };
  }, []);

  const handleToggleFullScreen = (): void => {
    if (document.fullscreenElement) {
      void document.exitFullscreen().catch(() => undefined);
    } else {
      void stageRef.current?.requestFullscreen().catch(() => undefined);
    }
  };

  // Taking control puts the keyboard on the remote screen straight away.
  React.useEffect(() => {
    if (hasActiveLease) {
      surfaceEl?.focus();
    } else {
      heldKeysRef.current.clear();
    }
    // Only when control starts, or the screen appears while in control.
  }, [hasActiveLease, surfaceEl]);

  const keyboardState = controlState({ hasLease: hasActiveLease, screenFocused: surfaceFocused });
  const choice = screenChoice(wantedScreen, screenSource);

  const handleChooseScreen = (source: ScreenSource): void => {
    if (source === choice.selected && wantedScreen !== null) {
      return;
    }
    releaseHeldKeys();
    setWantedScreen(source);
    // Until the next frame says otherwise, nothing is known to be on view.
    setScreenSource(null);
    adapterRef.current?.sendShowScreen?.(source);
  };

  const handleSendEscape = (): void => {
    if (!hasActiveLeaseRef.current) {
      return;
    }
    adapterRef.current?.sendKey("Escape", true);
    adapterRef.current?.sendKey("Escape", false);
  };

  const terminalShown = React.useMemo(() => terminalSpans(terminalBuffer), [terminalBuffer]);
  // Follow new output, the way a terminal does, unless the person has scrolled up to read.
  const terminalLogRef = React.useRef<HTMLPreElement | null>(null);
  const terminalPinnedRef = React.useRef(true);
  React.useEffect(() => {
    const el = terminalLogRef.current;
    if (el && terminalPinnedRef.current) {
      el.scrollTop = el.scrollHeight;
    }
  }, [terminalShown]);

  const handleSendTerminalCommand = (event: React.SubmitEvent<HTMLFormElement>): void => {
    event.preventDefault();
    if (!hasActiveLeaseRef.current) {
      return;
    }
    if (terminalCommand.trim().length === 0) {
      return;
    }
    const payload = terminalCommand.endsWith("\n") ? terminalCommand : `${terminalCommand}\n`;
    const encoded = Array.from(new TextEncoder().encode(payload));
    adapterRef.current?.sendTerminalInput(terminalSessionId, encoded);
    setTerminalCommand("");
  };

  const activeLease = hasActiveLease ? lease : null;

  const bannerMessage: React.ReactNode =
    contestedBy !== null ? (
      intl.formatMessage(
        {
          id: "liveview.controlledByContested",
          defaultMessage: "Controlled by {holderSubject} (contested)",
        },
        { holderSubject: contestedBy },
      )
    ) : activeLease !== null ? (
      <LeaseCountdownText expiresAt={activeLease.expiresAt} timeZone={timeZone} />
    ) : (
      intl.formatMessage({
        id: "liveview.viewOnlyMode",
        defaultMessage: "View-only mode",
      })
    );

  // In the chat's side panel a sleeping computer is just its status line.
  const idle = embedded && computerState === "asleep";

  return (
    <div className={`stack liveview${embedded ? " liveview--embedded" : ""}`}>
      {embedded ? null : (
        <header className="cluster" style={{ justifyContent: "space-between" }}>
          <div className="cluster">
            <Heading style={{ margin: 0, fontSize: "var(--text-2xl)" }}>
              <FormattedMessage id="liveview.title" defaultMessage="Live View" />
            </Heading>
            <Badge variant={connectionState === "connected" ? "success" : "neutral"}>
              {connectionState}
            </Badge>
          </div>
          <div className="cluster">
            <Select
              label={intl.formatMessage({
                id: "liveview.transportLabel",
                defaultMessage: "Stream transport",
              })}
              hideLabel
              value={transport}
              onValueChange={(val) => {
                if (val === "ws-png" || val === "novnc" || val === "webrtc") {
                  setTransport(val);
                }
              }}
              options={[
                { value: "ws-png", label: "WebSocket PNG" },
                { value: "novnc", label: "noVNC" },
                { value: "webrtc", label: "WebRTC" },
              ]}
            />
          </div>
        </header>
      )}

      {botName !== undefined ? (
        <ComputerCard
          botId={botId ?? sandboxId}
          botName={botName}
          onAwake={() => {
            setReconnects((n) => n + 1);
          }}
          onStateChange={setComputerState}
        />
      ) : null}

      {idle ? (
        <p className="liveview__hint">
          <FormattedMessage
            id="liveview.idleHint"
            defaultMessage="Wake the computer to watch its screen, terminal and files. It wakes by itself when the bot needs it."
          />
        </p>
      ) : null}

      {embedded && !idle ? (
        <div className="liveview__control" role="status">
          <span className="liveview__control-text">
            <Hand size={15} aria-hidden="true" />
            {hasActiveLease ? (
              bannerMessage
            ) : (
              <FormattedMessage id="liveview.viewOnlyShort" defaultMessage="View only" />
            )}
          </span>
          {hasActiveLease ? (
            <Button
              ref={handBackRef}
              variant="secondary"
              size="sm"
              disabled={isLeasePending}
              onClick={() => void handleHandBack()}
            >
              <FormattedMessage id="liveview.doneHandBack" defaultMessage="Done, hand back" />
            </Button>
          ) : (
            <Button
              variant="secondary"
              size="sm"
              disabled={isLeasePending}
              onClick={() => void handleTakeControl()}
            >
              <FormattedMessage id="liveview.takeControl" defaultMessage="Take control" />
            </Button>
          )}
        </div>
      ) : null}

      {embedded ? null : (
        <Banner
          variant="control"
          role="status"
          title={bannerMessage}
          actions={
            hasActiveLease ? (
              <Button
                ref={handBackRef}
                variant="secondary"
                size="sm"
                disabled={isLeasePending}
                onClick={() => void handleHandBack()}
              >
                <FormattedMessage id="liveview.doneHandBack" defaultMessage="Done, hand back" />
              </Button>
            ) : (
              <Button
                variant="primary"
                size="sm"
                disabled={isLeasePending}
                onClick={() => void handleTakeControl()}
              >
                <FormattedMessage id="liveview.takeControl" defaultMessage="Take control" />
              </Button>
            )
          }
        >
          {hasActiveLease ? (
            <FormattedMessage
              id="liveview.inputCaptured"
              defaultMessage="Keyboard and pointer input captured (active lease)."
            />
          ) : leaseExpiredNotice ? (
            <FormattedMessage
              id="liveview.leaseExpired"
              defaultMessage="Control lease expired. Input capture disabled."
            />
          ) : (
            <FormattedMessage
              id="liveview.inputBlockedNoLease"
              defaultMessage="Read-only view. Take control to send keyboard or pointer input."
            />
          )}
        </Banner>
      )}

      {leaseError ? (
        <Banner variant="danger" role="alert">
          {leaseError}
        </Banner>
      ) : null}

      {idle ? null : (
        <Tabs defaultValue="screen">
          <TabsList>
            <TabsTrigger value="screen">
              <FormattedMessage id="liveview.screenTab" defaultMessage="Screen" />
            </TabsTrigger>
            <TabsTrigger value="terminal">
              <FormattedMessage id="liveview.terminalTab" defaultMessage="Terminal" />
            </TabsTrigger>
            <TabsTrigger value="files">
              <FormattedMessage id="liveview.filesTab" defaultMessage="Files" />
            </TabsTrigger>
          </TabsList>

          {helpReason && (
            <Banner variant="warning" role="alert">
              <div className="cluster" style={{ justifyContent: "space-between", width: "100%" }}>
                <span>
                  <FormattedMessage
                    id="liveview.helpNeededBanner"
                    defaultMessage="Your bot needs your help: {reason}"
                    values={{ reason: helpReason }}
                  />
                </span>
                {runId && (
                  <Button
                    type="button"
                    variant="primary"
                    size="sm"
                    onClick={() => {
                      void handleResolveHelp();
                    }}
                  >
                    <FormattedMessage
                      id="liveview.helpDoneHandBack"
                      defaultMessage="Done — Hand back"
                    />
                  </Button>
                )}
              </div>
            </Banner>
          )}

          {statusLine && (!embedded || connectionState !== "connected") && (
            <div
              data-testid="liveview-status-line"
              style={{
                fontSize: "var(--text-sm)",
                color: "var(--text-muted)",
                padding: "var(--space-1) 0",
              }}
            >
              {statusLine}
            </div>
          )}

          <TabsContent value="screen">
            <Card
              title={
                botName !== undefined && botName !== ""
                  ? intl.formatMessage(
                      { id: "liveview.botScreen", defaultMessage: "{botName} Desktop" },
                      { botName },
                    )
                  : intl.formatMessage(
                      {
                        id: "liveview.sandboxLabel",
                        defaultMessage: "Sandbox {sandboxId}",
                      },
                      { sandboxId },
                    )
              }
            >
              <div ref={stageRef} className="liveview__stage" data-testid="liveview-stage">
                <div className="liveview__screen-tools">
                  <div
                    className="liveview__switch"
                    role="group"
                    aria-labelledby="liveview-switch-label"
                  >
                    <span id="liveview-switch-label" className="liveview__switch-label">
                      <FormattedMessage id="liveview.showLabel" defaultMessage="Show" />
                    </span>
                    <button
                      type="button"
                      className="chip"
                      aria-pressed={choice.selected === "desktop"}
                      onClick={() => {
                        handleChooseScreen("desktop");
                      }}
                    >
                      <FormattedMessage id="liveview.showDesktop" defaultMessage="Desktop" />
                    </button>
                    <button
                      type="button"
                      className="chip"
                      aria-pressed={choice.selected === "browser"}
                      onClick={() => {
                        handleChooseScreen("browser");
                      }}
                    >
                      <FormattedMessage id="liveview.showBrowser" defaultMessage="Browser" />
                    </button>
                  </div>
                  {choice.desktopMissing ? (
                    <p className="liveview__switch-note" data-testid="liveview-source">
                      <FormattedMessage
                        id="liveview.desktopNotRunning"
                        defaultMessage="No desktop is running yet, so this shows the browser page."
                      />
                    </p>
                  ) : null}
                  {frameSrc && frameBlack && screenSource === "desktop" ? (
                    <p className="liveview__switch-note" data-testid="liveview-desktop-empty">
                      <FormattedMessage
                        id="liveview.desktopEmpty"
                        defaultMessage="Nothing is open on the desktop. Choose Browser to see the bot's browser."
                      />
                    </p>
                  ) : null}
                  {fullScreenSupported ? (
                    <Button
                      variant="ghost"
                      size="sm"
                      className="liveview__fullscreen"
                      onClick={handleToggleFullScreen}
                    >
                      {fullScreen ? (
                        <Minimize2 size={15} aria-hidden="true" />
                      ) : (
                        <Maximize2 size={15} aria-hidden="true" />
                      )}
                      {fullScreen ? (
                        <FormattedMessage
                          id="liveview.exitFullScreen"
                          defaultMessage="Exit full screen"
                        />
                      ) : (
                        <FormattedMessage id="liveview.fullScreen" defaultMessage="Full screen" />
                      )}
                    </Button>
                  ) : null}
                </div>

                {keyboardState !== "view-only" ? (
                  <div
                    className="liveview__capture"
                    data-state={keyboardState}
                    data-testid="liveview-capture"
                    aria-live="polite"
                  >
                    <span className="liveview__capture-text">
                      <Hand size={15} aria-hidden="true" />
                      {keyboardState === "in-control" ? (
                        <FormattedMessage
                          id="liveview.captureOn"
                          defaultMessage="You have control. Keys and clicks go to the bot's computer. Press Escape to release the keyboard."
                        />
                      ) : (
                        <FormattedMessage
                          id="liveview.captureOff"
                          defaultMessage="You have control. Click the screen to type into it again."
                        />
                      )}
                    </span>
                    <Button variant="secondary" size="sm" onClick={handleSendEscape}>
                      <FormattedMessage id="liveview.sendEscape" defaultMessage="Send Escape" />
                    </Button>
                  </div>
                ) : null}

                {/* The lint rule does not count "application" as interactive; a remote screen is. */}
                {/* eslint-disable-next-line jsx-a11y/no-noninteractive-element-interactions */}
                <div
                  ref={setSurface}
                  className="liveview__surface"
                  data-testid="liveview-surface"
                  data-control={hasActiveLease ? "on" : "off"}
                  // A remote screen takes keys and clicks itself; it is not a button.
                  role="application"
                  aria-label={intl.formatMessage({
                    id: "liveview.surfaceAriaLabel",
                    defaultMessage: "Sandbox live screen",
                  })}
                  aria-describedby={hasActiveLease ? "liveview-capture-help" : undefined}
                  aria-disabled={!hasActiveLease}
                  // eslint-disable-next-line jsx-a11y/no-noninteractive-tabindex
                  tabIndex={hasActiveLease ? 0 : -1}
                  onMouseDown={handleCanvasMouseDown}
                  onContextMenu={handleCanvasContextMenu}
                  onWheel={handleCanvasWheel}
                  onFocus={() => {
                    setSurfaceFocused(true);
                  }}
                  onBlur={() => {
                    setSurfaceFocused(false);
                    releaseHeldKeys();
                  }}
                  style={{ minHeight: embedded ? "11rem" : "20rem" }}
                >
                  {hasActiveLease ? (
                    <span id="liveview-capture-help" className="sr-only">
                      <FormattedMessage
                        id="liveview.captureHelp"
                        defaultMessage="Every key goes to the bot's computer, Tab included. Press Escape to leave."
                      />
                    </span>
                  ) : null}
                  {frameSrc && frameBlank ? (
                    <p style={{ color: "var(--text-secondary)", margin: "var(--space-4)" }}>
                      <FormattedMessage
                        id="liveview.nothingOnScreen"
                        defaultMessage="Nothing on screen yet. The screen shows a browser page once the bot opens one; commands and files it has used appear under Terminal and Files."
                      />
                    </p>
                  ) : null}
                  {frameSrc ? (
                    <img
                      ref={screenImageRef}
                      className="liveview__screen-img"
                      data-screen-source={screenSource ?? undefined}
                      src={frameSrc}
                      draggable={false}
                      onLoad={(e) => {
                        setFrameBlank(e.currentTarget.naturalWidth <= 1);
                        setFrameBlack(screenSource === "desktop" && imageIsBlack(e.currentTarget));
                      }}
                      alt={
                        screenSource === "desktop"
                          ? intl.formatMessage({
                              id: "liveview.desktopFrameAlt",
                              defaultMessage: "The bot computer's whole desktop",
                            })
                          : intl.formatMessage({
                              id: "liveview.screenFrameAlt",
                              defaultMessage: "Live sandbox display frame",
                            })
                      }
                      style={{ display: frameBlank ? "none" : "block" }}
                    />
                  ) : (
                    <LiveEmptyState
                      phase={livePhase({ computerState, connectionState, hasContent: false })}
                      pane="screen"
                      botName={botName}
                    />
                  )}
                </div>
              </div>
            </Card>
          </TabsContent>

          <TabsContent value="terminal">
            <Card
              title={
                botName !== undefined
                  ? intl.formatMessage(
                      { id: "liveview.terminalOf", defaultMessage: "{botName} Terminal" },
                      { botName },
                    )
                  : intl.formatMessage({ id: "liveview.terminalTab", defaultMessage: "Terminal" })
              }
            >
              <pre
                ref={terminalLogRef}
                onScroll={(e) => {
                  const el = e.currentTarget;
                  terminalPinnedRef.current = el.scrollHeight - el.scrollTop - el.clientHeight < 24;
                }}
                role="log"
                aria-live="polite"
                aria-label={intl.formatMessage({
                  id: "liveview.terminalOutputLabel",
                  defaultMessage: "Terminal output",
                })}
                style={{
                  minHeight: "16rem",
                  maxHeight: "24rem",
                  overflowY: "auto",
                  padding: "var(--space-3)",
                  margin: "0 0 var(--space-3)",
                  borderRadius: "var(--radius-md)",
                  border: "1px solid var(--border-subtle)",
                  backgroundColor: "var(--bg-subtle)",
                  fontFamily: "var(--font-mono)",
                  fontSize: "var(--text-xs)",
                  whiteSpace: "pre-wrap",
                }}
              >
                {terminalShown.length > 0
                  ? terminalShown.map((span, index) => (
                      <span
                        key={index}
                        className={`term-span${span.color !== null ? ` term-c${String(span.color)}` : ""}${span.bold ? " term-b" : ""}`}
                      >
                        {span.text}
                      </span>
                    ))
                  : null}
                {terminalShown.length === 0 ? (
                  <LiveEmptyState
                    phase={livePhase({ computerState, connectionState, hasContent: false })}
                    pane="terminal"
                    botName={botName}
                  />
                ) : null}
              </pre>

              <form className="stack" onSubmit={handleSendTerminalCommand}>
                <Input
                  label={intl.formatMessage({
                    id: "liveview.terminalCommandLabel",
                    defaultMessage: "Terminal command",
                  })}
                  value={terminalCommand}
                  onChange={(e) => {
                    setTerminalCommand(e.target.value);
                  }}
                  disabled={!hasActiveLease}
                  placeholder={
                    hasActiveLease
                      ? intl.formatMessage({
                          id: "liveview.terminalCommandPlaceholder",
                          defaultMessage: "Enter command to run in sandbox...",
                        })
                      : intl.formatMessage({
                          id: "liveview.terminalLockedPlaceholder",
                          defaultMessage: "Take control to enable terminal input",
                        })
                  }
                />
                <div className="cluster" style={{ justifyContent: "flex-end" }}>
                  <Button
                    type="submit"
                    variant="primary"
                    disabled={!hasActiveLease || terminalCommand.trim().length === 0}
                  >
                    <FormattedMessage id="liveview.sendCommand" defaultMessage="Send command" />
                  </Button>
                </div>
              </form>
            </Card>
          </TabsContent>

          <TabsContent value="files">
            <Card className="stack">
              <form
                className="stack"
                onSubmit={(event) => {
                  void handleUploadFile(event);
                }}
              >
                <Input
                  label={intl.formatMessage({
                    id: "liveview.uploadFile",
                    defaultMessage: "Upload file",
                  })}
                  placeholder="notes.txt"
                  value={uploadFilename}
                  onChange={(e) => {
                    setUploadFilename(e.target.value);
                  }}
                />
                <Input
                  label="Content"
                  placeholder="File contents..."
                  value={uploadContent}
                  onChange={(e) => {
                    setUploadContent(e.target.value);
                  }}
                />
                <div className="cluster" style={{ justifyContent: "flex-end" }}>
                  <Button type="submit" variant="primary" disabled={!uploadFilename.trim()}>
                    <FormattedMessage id="liveview.uploadFile" defaultMessage="Upload file" />
                  </Button>
                </div>
              </form>
              {botFiles.length === 0 ? (
                <p style={{ color: "var(--text-muted)", margin: 0 }}>
                  <FormattedMessage
                    id="liveview.noFiles"
                    defaultMessage="No files transferred yet."
                  />
                </p>
              ) : (
                <ul style={{ margin: 0, paddingLeft: "1.25rem" }}>
                  {botFiles.map((f) => (
                    <li key={f.id}>
                      <span>{f.name}</span> ({f.size_bytes} B){" "}
                      <a
                        href={`/v1/bots/${encodeURIComponent(f.bot_id)}/files/${encodeURIComponent(f.id)}`}
                      >
                        <FormattedMessage id="liveview.downloadFile" defaultMessage="Download" />
                      </a>
                    </li>
                  ))}
                </ul>
              )}
            </Card>
          </TabsContent>
        </Tabs>
      )}
    </div>
  );
}

/**
 * The message an empty Screen or Terminal shows: asleep, connecting, or awake and waiting for the
 * bot to do something. A spinner marks the states that resolve by themselves.
 */
function LiveEmptyState({
  phase,
  pane,
  botName,
}: {
  readonly phase: LivePhase;
  readonly pane: "screen" | "terminal";
  readonly botName: string | undefined;
}): React.ReactElement | null {
  if (phase === "live") return null;
  const name = botName !== undefined && botName !== "" ? botName : "The bot";
  let title: React.ReactElement;
  let detail: React.ReactElement;
  switch (phase) {
    case "asleep":
      title = (
        <FormattedMessage
          id="liveview.state.asleep"
          defaultMessage="{botName}'s computer is asleep"
          values={{ botName: name }}
        />
      );
      detail = (
        <FormattedMessage
          id="liveview.state.asleepDetail"
          defaultMessage="It wakes by itself when the bot needs it, or press Wake above."
        />
      );
      break;
    case "unavailable":
      title = (
        <FormattedMessage
          id="liveview.state.unavailable"
          defaultMessage="This bot has no computer right now"
        />
      );
      detail = (
        <FormattedMessage
          id="liveview.state.unavailableDetail"
          defaultMessage="The server is running without a sandbox, so there is no screen or terminal to show."
        />
      );
      break;
    case "connecting":
      title = <FormattedMessage id="liveview.state.connecting" defaultMessage="Connecting…" />;
      detail = (
        <FormattedMessage
          id="liveview.state.connectingDetail"
          defaultMessage="Reaching the bot's computer. This usually takes a few seconds."
        />
      );
      break;
    default:
      title = (
        <FormattedMessage id="liveview.state.waiting" defaultMessage="Waiting for activity" />
      );
      detail =
        pane === "screen" ? (
          <FormattedMessage
            id="liveview.state.waitingScreen"
            defaultMessage="The screen appears here as soon as the bot opens a page or an app."
          />
        ) : (
          <FormattedMessage
            id="liveview.state.waitingTerminal"
            defaultMessage="Commands the bot runs, and their output, appear here."
          />
        );
  }
  return (
    <div
      className="liveview__state"
      data-phase={phase}
      data-testid={"liveview-state-" + pane}
      aria-live="polite"
    >
      <span className="liveview__state-icon" aria-hidden="true">
        {phase === "connecting" ? (
          <LoaderCircle size={18} className="tool-line__spin" />
        ) : phase === "asleep" ? (
          <Moon size={18} />
        ) : phase === "unavailable" ? (
          <MonitorOff size={18} />
        ) : (
          <Activity size={18} />
        )}
      </span>
      <strong>{title}</strong>
      <span className="liveview__state-detail">{detail}</span>
    </div>
  );
}
