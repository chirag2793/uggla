import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { UgglaApiClient } from "../../api/client";
import { AppIntlProvider } from "../../i18n";
import { UgglaAppProvider } from "../../state/sessionStore";
import { FlightPicker } from "./FlightPicker";

const ok = (level: string) =>
  new Response(JSON.stringify({ level }), { headers: { "content-type": "application/json" } });

function show(save: (level: string) => Response, codingAgent = true) {
  const saved: string[] = [];
  const fetchFn = vi.fn<typeof fetch>((input, init) => {
    const url = input instanceof Request ? input.url : String(input);
    if (!url.endsWith("/v1/bots/b1/flight")) {
      return Promise.resolve(new Response("{}", { status: 404 }));
    }
    if (init?.method === "PUT") {
      const { level } = JSON.parse(init.body as string) as { level: string };
      saved.push(level);
      return Promise.resolve(save(level));
    }
    return Promise.resolve(ok("glide"));
  });
  render(
    <AppIntlProvider>
      <UgglaAppProvider
        apiClient={new UgglaApiClient({ fetchImpl: fetchFn })}
        initialSession={null}
        initialPolicyLock={null}
      >
        <FlightPicker botId="b1" botName="Pip" codingAgent={codingAgent} />
      </UgglaAppProvider>
    </AppIntlProvider>,
  );
  return { saved };
}

describe("FlightPicker", () => {
  it("saves a more careful level at once and closes with Escape", async () => {
    const { saved } = show(ok);
    fireEvent.click(await screen.findByRole("button", { name: /pip works: glide/i }));
    expect(screen.getByRole("radio", { name: /glide/i })).toBeChecked();
    fireEvent.click(screen.getByRole("radio", { name: /perch/i }));
    expect(await screen.findByRole("button", { name: /pip works: perch/i })).toBeInTheDocument();
    expect(saved).toEqual(["perch"]);
    fireEvent.keyDown(screen.getByRole("radio", { name: /perch/i }), { key: "Escape" });
    expect(screen.queryByRole("radio")).not.toBeInTheDocument();
  });

  it("soars only after the person confirms it", async () => {
    const { saved } = show(ok);
    fireEvent.click(await screen.findByRole("button", { name: /pip works: glide/i }));
    fireEvent.click(screen.getByRole("radio", { name: /soar/i }));
    fireEvent.click(await screen.findByRole("button", { name: "Cancel" }));
    expect(saved).toEqual([]);
    await waitFor(() => {
      expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    });
    fireEvent.click(screen.getByRole("radio", { name: /soar/i }));
    fireEvent.click(await screen.findByRole("button", { name: "Let it soar" }));
    expect(await screen.findByRole("button", { name: /pip works: soar/i })).toBeInTheDocument();
    expect(saved).toEqual(["soar"]);
  });

  it("says what soaring means when a model answers, and that it also counts for an agent", async () => {
    show(ok, false);
    fireEvent.click(await screen.findByRole("button", { name: /pip works: glide/i }));
    const soar = screen.getByRole("radio", { name: /soar/i });
    expect(soar).toHaveAccessibleDescription(/folders you shared/i);
    fireEvent.click(soar);
    expect(await screen.findByRole("dialog")).toHaveTextContent(/if you later let a coding agent/i);
  });

  it("keeps showing the old level when saving fails", async () => {
    show(() => new Response("{}", { status: 500 }));
    fireEvent.click(await screen.findByRole("button", { name: /pip works: glide/i }));
    fireEvent.click(screen.getByRole("radio", { name: /perch/i }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Nothing changed");
    expect(screen.getByRole("radio", { name: /glide/i })).toBeChecked();
  });
});
