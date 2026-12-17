import { describe, expect, it } from "vitest";
import { controlState, livePhase, screenChoice } from "./liveState";

describe("what an empty Live View panel says", () => {
  it("says asleep, connecting or waiting, and nothing once there is content", () => {
    expect(
      livePhase({ computerState: "asleep", connectionState: "disconnected", hasContent: false }),
    ).toBe("asleep");
    expect(
      livePhase({ computerState: "awake", connectionState: "connecting", hasContent: false }),
    ).toBe("connecting");
    expect(
      livePhase({ computerState: null, connectionState: "disconnected", hasContent: false }),
    ).toBe("connecting");
    expect(
      livePhase({ computerState: "awake", connectionState: "connected", hasContent: false }),
    ).toBe("waiting");
    expect(
      livePhase({ computerState: "unavailable", connectionState: "connected", hasContent: false }),
    ).toBe("unavailable");
    expect(
      livePhase({ computerState: "asleep", connectionState: "connected", hasContent: true }),
    ).toBe("live");
  });
});

describe("who has the keyboard", () => {
  it("is view-only without control, and in control only while the screen has focus", () => {
    expect(controlState({ hasLease: false, screenFocused: true })).toBe("view-only");
    expect(controlState({ hasLease: true, screenFocused: true })).toBe("in-control");
    expect(controlState({ hasLease: true, screenFocused: false })).toBe("keyboard-released");
  });
});

describe("the Desktop/Browser switch", () => {
  it("follows the server until the person chooses", () => {
    expect(screenChoice(null, null)).toEqual({ selected: "desktop", desktopMissing: false });
    expect(screenChoice(null, "browser")).toEqual({ selected: "browser", desktopMissing: false });
    expect(screenChoice("browser", "desktop")).toEqual({
      selected: "browser",
      desktopMissing: false,
    });
  });

  it("says so when the desktop was chosen but only the browser is running", () => {
    expect(screenChoice("desktop", "browser")).toEqual({
      selected: "desktop",
      desktopMissing: true,
    });
    // Not before the first frame after the choice arrives.
    expect(screenChoice("desktop", null)).toEqual({ selected: "desktop", desktopMissing: false });
  });
});
