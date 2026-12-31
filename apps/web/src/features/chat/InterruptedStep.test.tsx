import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { ApiError, createApiClient } from "../../api/client";
import { AppIntlProvider } from "../../i18n";
import { UgglaAppProvider } from "../../state/sessionStore";
import { InterruptedStep } from "./InterruptedStep";

const RUN = "22222222-2222-4222-8222-222222222222";

function mount(api: ReturnType<typeof createApiClient>) {
  return render(
    <AppIntlProvider>
      <UgglaAppProvider apiClient={api} initialSession={null} initialPolicyLock={null}>
        <InterruptedStep runId={RUN} />
      </UgglaAppProvider>
    </AppIntlProvider>,
  );
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("a run cut off in the middle of a call", () => {
  function waiting() {
    const api = createApiClient();
    vi.spyOn(api, "getInterruptedStep").mockResolvedValue({
      step_no: 4,
      tool: "send_mail",
      arguments: '{"to":"[EMAIL]"}',
      started_at: "2026-01-02T03:04:05Z",
    });
    return api;
  }

  // First in this file: React warns only once per component.
  it("draws the tool name without a warning about keys", async () => {
    const errors = vi.spyOn(console, "error").mockImplementation(() => undefined);
    mount(waiting());
    await screen.findByText("send_mail");
    expect(errors.mock.calls.filter((c) => String(c[0]).includes("key"))).toEqual([]);
  });

  it.each([
    ["Go on without repeating it", "skip"],
    ["Do it again", "again"],
  ] as const)("shows the call, and %s sends the choice for that step", async (label, choice) => {
    const api = waiting();
    const decide = vi.spyOn(api, "decideInterruptedStep").mockResolvedValue();
    mount(api);
    expect(await screen.findByText("send_mail")).toBeTruthy();
    expect(screen.getByText('{"to":"[EMAIL]"}')).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: label }));
    await waitFor(() => {
      expect(decide).toHaveBeenCalledWith(RUN, { step_no: 4, choice });
    });
    await waitFor(() => {
      expect(screen.queryByText("send_mail")).toBeNull();
    });
  });

  it("keeps the card and says why when the decision was not taken", async () => {
    const api = waiting();
    vi.spyOn(api, "decideInterruptedStep").mockRejectedValue(new Error("moved on"));
    mount(api);
    fireEvent.click(await screen.findByRole("button", { name: "Do it again" }));
    expect((await screen.findByRole("alert")).textContent).toContain("moved on");
    expect(screen.getByText("send_mail")).toBeTruthy();
  });

  it("shows nothing when the run waits for something else", async () => {
    const api = createApiClient();
    const get = vi.spyOn(api, "getInterruptedStep").mockRejectedValue(new ApiError(404, "none"));
    const { container } = mount(api);
    await waitFor(() => {
      expect(get).toHaveBeenCalled();
    });
    expect(container.querySelector(".chat-approval, [role=alert]")).toBeNull();
  });
});
