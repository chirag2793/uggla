/**
 * What the Screen and Terminal panels should say when there is nothing to show yet, so an empty
 * panel always explains itself instead of looking broken.
 */
export type LivePhase = "asleep" | "unavailable" | "connecting" | "waiting" | "live";

export function livePhase(input: {
  /** The bot computer's state from ComputerCard, or null when not known (no bot or not loaded). */
  readonly computerState: string | null;
  readonly connectionState: "connecting" | "connected" | "disconnected";
  /** Whether there is something to show (a frame, or terminal output). */
  readonly hasContent: boolean;
}): LivePhase {
  if (input.hasContent) return "live";
  if (input.computerState === "asleep") return "asleep";
  if (input.computerState === "unavailable") return "unavailable";
  if (input.connectionState !== "connected") return "connecting";
  return "waiting";
}

/**
 * Who the keyboard and pointer belong to. With control, keys go to the bot computer only while
 * its screen has focus; Escape, a click elsewhere or Tab away (from outside) hands the keyboard
 * back to the page, and control itself stays until "Done, hand back".
 */
export type ControlState = "view-only" | "in-control" | "keyboard-released";

export function controlState(input: {
  readonly hasLease: boolean;
  /** Whether the remote screen has keyboard focus. */
  readonly screenFocused: boolean;
}): ControlState {
  if (!input.hasLease) return "view-only";
  return input.screenFocused ? "in-control" : "keyboard-released";
}

export type ScreenChoiceSource = "browser" | "desktop";

/**
 * What the Desktop/Browser switch shows as selected, and whether to say the desktop is not
 * running. The person's choice wins; before they choose, it follows what the server sends.
 */
export function screenChoice(
  wanted: ScreenChoiceSource | null,
  shown: ScreenChoiceSource | null,
): { readonly selected: ScreenChoiceSource; readonly desktopMissing: boolean } {
  return {
    selected: wanted ?? shown ?? "desktop",
    // The server falls back to the browser page when no desktop runs.
    desktopMissing: wanted === "desktop" && shown === "browser",
  };
}
