import { describe, expect, it } from "vitest";
import { livePhase } from "./liveState";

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
