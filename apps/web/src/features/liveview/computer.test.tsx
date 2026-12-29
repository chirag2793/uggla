import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { createApiClient, type FetchLike } from "../../api/client";
import type { UiSession } from "../../api/types";
import { UgglaWsClient, type WebSocketFactory, type WebSocketLike } from "../../api/wsClient";
import { UgglaAppProvider } from "../../state/sessionStore";
import { ComputerCard } from "./ComputerCard";
import { terminalSpans, terminalText } from "./terminalText";

const SESSION: UiSession = {
  authenticated: true,
  edition: "local",
  subject_id: "u",
  org_id: "o",
  display_name: "owner",
  roles: ["owner"],
  device_id: null,
  device_bound: false,
  csrf_token: "c",
  expires_at: null,
};

function ws(): UgglaWsClient {
  const socket: WebSocketLike = {
    readyState: 3,
    send: vi.fn(),
    close: vi.fn(),
    onopen: null,
    onclose: null,
    onerror: null,
    onmessage: null,
  };
  const factory: WebSocketFactory = () => socket;
  return new UgglaWsClient({ url: "ws://localhost/ws", webSocketFactory: factory });
}

describe("terminalText", () => {
  it("drops cursor-position requests and colour codes", () => {
    expect(terminalText("~ $ \u001b[6n~ $ \u001b[6n")).toBe("~ $ ~ $");
    expect(terminalText("\u001b[1;36mlinger\u001b[m  \u001b[1;34mwork\u001b[m")).toBe(
      "linger  work",
    );
  });

  it("keeps the standard colours and bold, and the spaces between them", () => {
    const spans = terminalSpans("\u001b[1;36mlinger\u001b[m  \u001b[1;34mwork\u001b[m");
    expect(spans).toEqual([
      { text: "linger", color: 6, bold: true },
      { text: "  ", color: null, bold: false },
      { text: "work", color: 4, bold: true },
    ]);
  });

  it("applies carriage returns and backspaces like a terminal", () => {
    expect(terminalText("abc\rX")).toBe("Xbc");
    expect(terminalText("ab\b \bc")).toBe("ac");
    expect(terminalText("one\r\ntwo\n")).toBe("one\ntwo\n");
  });
});

describe("ComputerCard", () => {
  it("shows an asleep computer and wakes it on request", async () => {
    const user = userEvent.setup();
    let state = "asleep";
    const fetchMock = vi.fn<FetchLike>((input, init) => {
      const url =
        typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
      if (url.endsWith("/v1/bots/b1/computer")) {
        if (init?.method === "POST") {
          state = "awake";
        }
        return Promise.resolve(
          new Response(JSON.stringify({ state, rootful: true }), {
            status: 200,
            headers: { "Content-Type": "application/json" },
          }),
        );
      }
      return Promise.resolve(new Response("{}", { status: 404 }));
    });
    render(
      <UgglaAppProvider
        apiClient={createApiClient({ fetchImpl: fetchMock })}
        wsClient={ws()}
        initialSession={SESSION}
      >
        <ComputerCard botId="b1" botName="shobhna" />
      </UgglaAppProvider>,
    );

    expect(await screen.findByText("Asleep")).toBeInTheDocument();
    expect(screen.getByText("shobhna's computer")).toBeInTheDocument();
    expect(screen.getByText(/runs as root on this machine/)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Wake up" }));
    await waitFor(() => {
      expect(screen.getByText("Awake")).toBeInTheDocument();
    });
    expect(screen.queryByRole("button", { name: "Wake up" })).not.toBeInTheDocument();
  });

  it("stays out of the way when this server has no computers", async () => {
    const fetchMock = vi.fn<FetchLike>(() =>
      Promise.resolve(
        new Response(JSON.stringify({ state: "unavailable", rootful: false }), {
          status: 200,
          headers: { "Content-Type": "application/json" },
        }),
      ),
    );
    const { container } = render(
      <UgglaAppProvider
        apiClient={createApiClient({ fetchImpl: fetchMock })}
        wsClient={ws()}
        initialSession={SESSION}
      >
        <ComputerCard botId="b1" botName="shobhna" />
      </UgglaAppProvider>,
    );
    await waitFor(() => {
      expect(fetchMock).toHaveBeenCalled();
    });
    expect(container.querySelector(".computer-card")).toBeNull();
  });
});
