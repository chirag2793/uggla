import type * as React from "react";
import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { WebSocketFactory, WebSocketLike } from "../api/wsClient";
import { UgglaWsClient } from "../api/wsClient";
import { PREF_THEME_KEY, UgglaAppProvider, useUgglaApp } from "../state/sessionStore";
import { GLASS_THEME_ATTRIBUTE, THEME_ATTRIBUTE } from "../tokens/themes";
import { ThemeToggleButton } from "./ThemeToggle";

function stubWs(): UgglaWsClient {
  const socket: WebSocketLike = {
    readyState: 3,
    send: vi.fn(),
    close: vi.fn(),
    onopen: null,
    onclose: null,
    onerror: null,
    onmessage: null,
  };
  const webSocketFactory: WebSocketFactory = () => socket;
  return new UgglaWsClient({ url: "ws://localhost/ws", webSocketFactory });
}

function Probe(): React.ReactElement {
  const { theme, themeChoice, setTheme } = useUgglaApp();
  return (
    <>
      <span data-testid="probe-theme">{theme}</span>
      <span data-testid="probe-choice">{themeChoice}</span>
      <button
        type="button"
        onClick={() => {
          setTheme("glass-light");
        }}
      >
        Settings picks glass light
      </button>
      <ThemeToggleButton />
    </>
  );
}

function mount(): void {
  render(
    <UgglaAppProvider wsClient={stubWs()} loginEnabled={false}>
      <Probe />
    </UgglaAppProvider>,
  );
}

describe("ThemeToggle", () => {
  const originalMatchMedia = window.matchMedia.bind(window);

  afterEach(() => {
    window.localStorage.clear();
    document.documentElement.removeAttribute(THEME_ATTRIBUTE);
    document.documentElement.removeAttribute(GLASS_THEME_ATTRIBUTE);
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: originalMatchMedia,
    });
  });

  it("flips the family, persists the choice, and stays in step with Settings", async () => {
    const user = userEvent.setup();
    window.localStorage.setItem(PREF_THEME_KEY, "light");
    mount();

    expect(screen.getByTestId("probe-theme")).toHaveTextContent("light");
    await user.click(screen.getByTestId("theme-toggle"));
    expect(screen.getByTestId("probe-theme")).toHaveTextContent("dark");
    expect(window.localStorage.getItem(PREF_THEME_KEY)).toBe("dark");
    expect(document.documentElement.getAttribute(THEME_ATTRIBUTE)).toBe("dark");
    expect(document.documentElement.getAttribute(GLASS_THEME_ATTRIBUTE)).toBe("dark");
    expect(screen.getByTestId("theme-toggle")).toHaveAttribute("aria-label", "Switch to light");

    await user.click(screen.getByRole("button", { name: "Settings picks glass light" }));
    expect(screen.getByTestId("probe-theme")).toHaveTextContent("glass-light");
    expect(screen.getByTestId("theme-toggle")).toHaveAttribute("aria-label", "Switch to dark");
    expect(window.localStorage.getItem(PREF_THEME_KEY)).toBe("glass-light");

    await user.click(screen.getByTestId("theme-toggle"));
    expect(document.documentElement.getAttribute(THEME_ATTRIBUTE)).toBe("glass-dark");
    expect(document.documentElement.getAttribute(GLASS_THEME_ATTRIBUTE)).toBe("dark");
  });

  it("does not leave high contrast on click, and System follows the scheme live", async () => {
    const user = userEvent.setup();
    const listeners = new Set<() => void>();
    let dark = false;
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: (query: string) => ({
        get matches() {
          return query === "(prefers-color-scheme: dark)" ? dark : false;
        },
        media: query,
        onchange: null,
        addListener: vi.fn(),
        removeListener: vi.fn(),
        addEventListener: (_type: string, listener: () => void) => {
          listeners.add(listener);
        },
        removeEventListener: (_type: string, listener: () => void) => {
          listeners.delete(listener);
        },
        dispatchEvent: () => false,
      }),
    });

    window.localStorage.setItem(PREF_THEME_KEY, "high-contrast");
    mount();
    expect(screen.getByTestId("theme-toggle")).toHaveAttribute("aria-disabled", "true");
    await user.click(screen.getByTestId("theme-toggle"));
    expect(document.documentElement.getAttribute(THEME_ATTRIBUTE)).toBe("high-contrast");
    expect(window.localStorage.getItem(PREF_THEME_KEY)).toBe("high-contrast");

    await user.click(screen.getByTestId("theme-menu"));
    await user.click(screen.getByRole("menuitemradio", { name: "Classic, follows system" }));
    expect(screen.getByTestId("probe-choice")).toHaveTextContent("system");
    expect(window.localStorage.getItem(PREF_THEME_KEY)).toBe("system");
    expect(document.documentElement.getAttribute(THEME_ATTRIBUTE)).toBe("light");

    dark = true;
    act(() => {
      for (const listener of listeners) {
        listener();
      }
    });
    expect(screen.getByTestId("probe-theme")).toHaveTextContent("dark");
    expect(document.documentElement.getAttribute(THEME_ATTRIBUTE)).toBe("dark");
    expect(document.documentElement.getAttribute(GLASS_THEME_ATTRIBUTE)).toBe("dark");
    expect(window.localStorage.getItem(PREF_THEME_KEY)).toBe("system");
  });

  it("starts in glass that follows the system when no theme is stored", async () => {
    const user = userEvent.setup();
    const listeners = new Set<() => void>();
    let dark = false;
    let more = false;
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: (query: string) => ({
        get matches() {
          if (query === "(prefers-color-scheme: dark)") return dark;
          if (query === "(prefers-contrast: more)") return more;
          return false;
        },
        media: query,
        onchange: null,
        addListener: vi.fn(),
        removeListener: vi.fn(),
        addEventListener: (_type: string, listener: () => void) => {
          listeners.add(listener);
        },
        removeEventListener: (_type: string, listener: () => void) => {
          listeners.delete(listener);
        },
        dispatchEvent: () => false,
      }),
    });
    const systemChanged = (): void => {
      act(() => {
        for (const listener of listeners) {
          listener();
        }
      });
    };

    mount();
    expect(screen.getByTestId("probe-choice")).toHaveTextContent("auto");
    expect(screen.getByTestId("probe-theme")).toHaveTextContent("glass-light");
    expect(document.documentElement.getAttribute(THEME_ATTRIBUTE)).toBe("glass-light");
    // Nothing is written until the person picks a theme.
    expect(window.localStorage.getItem(PREF_THEME_KEY)).toBeNull();

    dark = true;
    systemChanged();
    expect(document.documentElement.getAttribute(THEME_ATTRIBUTE)).toBe("glass-dark");
    expect(document.documentElement.getAttribute(GLASS_THEME_ATTRIBUTE)).toBe("dark");

    more = true;
    systemChanged();
    expect(document.documentElement.getAttribute(THEME_ATTRIBUTE)).toBe("high-contrast");

    more = false;
    systemChanged();
    await user.click(screen.getByTestId("theme-menu"));
    expect(screen.getByRole("menuitemradio", { name: "Glass, follows system" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    await user.click(screen.getByRole("menuitemradio", { name: "Light theme" }));
    expect(window.localStorage.getItem(PREF_THEME_KEY)).toBe("light");
    dark = false;
    systemChanged();
    dark = true;
    systemChanged();
    expect(document.documentElement.getAttribute(THEME_ATTRIBUTE)).toBe("light");

    await user.click(screen.getByTestId("theme-menu"));
    await user.click(screen.getByRole("menuitemradio", { name: "Glass, follows system" }));
    expect(window.localStorage.getItem(PREF_THEME_KEY)).toBe("auto");
    expect(document.documentElement.getAttribute(THEME_ATTRIBUTE)).toBe("glass-dark");
  });

  it("keeps a theme picked before glass became the default", () => {
    for (const stored of ["light", "dark", "glass-dark", "system"] as const) {
      window.localStorage.setItem(PREF_THEME_KEY, stored);
      const view = render(
        <UgglaAppProvider wsClient={stubWs()} loginEnabled={false}>
          <Probe />
        </UgglaAppProvider>,
      );
      expect(screen.getByTestId("probe-choice")).toHaveTextContent(stored);
      // jsdom's matchMedia matches nothing, so the classic System choice shows light.
      expect(screen.getByTestId("probe-theme")).toHaveTextContent(
        stored === "system" ? "light" : stored,
      );
      expect(window.localStorage.getItem(PREF_THEME_KEY)).toBe(stored);
      view.unmount();
    }
  });
});
