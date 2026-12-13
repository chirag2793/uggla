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
