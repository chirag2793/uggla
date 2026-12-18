import { readFileSync } from "node:fs";
import { render, renderHook, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import * as React from "react";
import { IntlProvider } from "react-intl";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MESSAGES } from "../i18n";
import { GlassProvider } from "./glassyui/glass-provider";
import { GlassDialog, GlassDialogContent, GlassDialogTitle } from "./glassyui/glass-dialog";
import { GlassControls } from "../features/settings/GlassControls";
import {
  GLASS_LENS_KEY,
  lensSupported,
  readGlassLens,
  setGlassLens,
  setGlassStrength,
} from "../state/glassLook";
import { glassBlurAt, useGlassLensActive, useSurfaceLens } from "./GlassLens";
import type * as RefractionFilter from "./glassyui/lib/use-refraction-filter";

type RefractionModule = typeof RefractionFilter;

// The lens itself measures the surface and builds a map, which jsdom cannot lay out. Its own tests
// live with Glassy UI; here it reports the surface it was asked about as drawn when enabled.
const lensCalls: { enabled: boolean; signature: string | undefined }[] = [];
vi.mock("./glassyui/lib/use-refraction-filter", async (importOriginal) => {
  const original = await importOriginal<RefractionModule>();
  return {
    ...original,
    useLensFilter: (_ref: unknown, options: { enabled: boolean; signature?: string }) => {
      lensCalls.push({ enabled: options.enabled, signature: options.signature });
      return options.enabled
        ? { active: true, filterElement: <svg data-testid="lens-filter" />, filterStyle: "url(#l)" }
        : { active: false, filterElement: null, filterStyle: undefined };
    },
  };
});

type Media = Partial<Record<string, boolean>>;

function stubMedia(matches: Media): void {
  vi.stubGlobal("matchMedia", (query: string) => ({
    matches: matches[query] ?? false,
    media: query,
    addEventListener: () => undefined,
    removeEventListener: () => undefined,
  }));
}

/** Makes this browser look like Chromium, the one engine that draws the lens. */
function asChromium(): void {
  Object.defineProperty(navigator, "userAgentData", {
    configurable: true,
    value: { brands: [] },
  });
}

function wrapper({ children }: { children: React.ReactNode }): React.ReactElement {
  return (
    <IntlProvider locale="en" messages={MESSAGES.en}>
      <GlassProvider defaultTheme="light">{children}</GlassProvider>
    </IntlProvider>
  );
}

beforeEach(() => {
  localStorage.clear();
  setGlassLens(false);
  setGlassStrength(0.75);
  lensCalls.length = 0;
  stubMedia({});
});

afterEach(() => {
  Reflect.deleteProperty(navigator, "userAgentData");
  vi.unstubAllGlobals();
});

describe("Glass lens setting", () => {
  it("is off until the person turns it on, and is kept in this browser", () => {
    expect(readGlassLens()).toBe(false);
    setGlassLens(true);
    expect(localStorage.getItem(GLASS_LENS_KEY)).toBe("on");
    expect(readGlassLens()).toBe(true);
    localStorage.setItem(GLASS_LENS_KEY, "sideways");
    expect(readGlassLens()).toBe(true);
    setGlassLens(false);
    expect(localStorage.getItem(GLASS_LENS_KEY)).toBe("off");
    expect(readGlassLens()).toBe(false);
  });

  it("is drawn only by Chromium", () => {
    // Chromium has userAgentData; WebKit and Gecko do not, and drop url() in backdrop-filter.
    expect(lensSupported({ userAgentData: {} })).toBe(true);
    expect(lensSupported({ vendor: "Apple Computer, Inc." })).toBe(false);
    expect(lensSupported({ oscpu: "Linux x86_64" })).toBe(false);
    expect(lensSupported(null)).toBe(false);
    vi.stubGlobal("ResizeObserver", undefined);
    expect(lensSupported({ userAgentData: {} })).toBe(false);
  });
});

describe("useGlassLensActive", () => {
  it("needs the setting and a browser that can draw it", () => {
    const { result, rerender } = renderHook(useGlassLensActive, { wrapper });
    expect(result.current).toBe(false);
    setGlassLens(true);
    rerender();
    expect(result.current).toBe(false);
    asChromium();
    rerender();
    expect(result.current).toBe(true);
  });

  it.each([
    ["(prefers-reduced-motion: reduce)", "less motion"],
    ["(prefers-reduced-transparency: reduce)", "less transparency"],
  ])("stays off when the system asks for %s", (query) => {
    asChromium();
    setGlassLens(true);
    stubMedia({ [query]: true });
    const { result } = renderHook(useGlassLensActive, { wrapper });
    expect(result.current).toBe(false);
  });

  it("stays off in the classic themes, which keep their surfaces solid", () => {
    asChromium();
    setGlassLens(true);
    const { result } = renderHook(useGlassLensActive, {
      wrapper: ({ children }) => (
        <GlassProvider
          defaultTheme="light"
          overrides={{ theme: "light", reduceTransparency: true }}
        >
          {children}
        </GlassProvider>
      ),
    });
    expect(result.current).toBe(false);
  });
});

describe("useSurfaceLens", () => {
  function Pane(): React.ReactElement {
    const ref = React.useRef<HTMLElement | null>(null);
    const lens = useSurfaceLens(ref);
    return (
      <aside ref={ref} data-testid="pane" {...lens.surfaceProps}>
        {lens.filterElement}
      </aside>
    );
  }

  it("leaves the pane as it is while the lens is off", () => {
    render(<Pane />, { wrapper });
    const pane = screen.getByTestId("pane");
    expect(pane).not.toHaveAttribute("data-glass-lens");
    expect(pane).not.toHaveAttribute("style");
    expect(lensCalls.every((call) => !call.enabled)).toBe(true);
  });

  it("frosts the lens as much as the pane and marks the pane while it is drawn", () => {
    asChromium();
    setGlassLens(true);
    setGlassStrength(0.5);
    render(<Pane />, { wrapper });
    const pane = screen.getByTestId("pane");
    expect(pane).toHaveAttribute("data-glass-lens", "active");
    expect(pane.style.getPropertyValue("--lg-lens-blur")).toBe(String(glassBlurAt(0.5)));
    expect(pane.style.getPropertyValue("--lg-lens-filter")).toBe("url(#l)");
    expect(screen.getByTestId("lens-filter")).toBeInTheDocument();
    // A new strength measures the lens again.
    expect(lensCalls.at(-1)?.signature).toContain(String(glassBlurAt(0.5)));
  });

  it("matches --glass-blur in tokens.css", () => {
    const tokens = readFileSync("src/tokens/tokens.css", "utf8");
    expect(tokens).toContain("--glass-blur: calc(8px + 16px * var(--glass-strength));");
    expect(glassBlurAt(0)).toBe(8);
    expect(glassBlurAt(1)).toBe(24);
  });
});

describe("dialogs", () => {
  function Dialog(): React.ReactElement {
    return (
      <GlassDialog open>
        <GlassDialogContent>
          <GlassDialogTitle>Rename</GlassDialogTitle>
        </GlassDialogContent>
      </GlassDialog>
    );
  }

  it("follow the Glass lens setting", () => {
    const { unmount } = render(<Dialog />, { wrapper });
    expect(screen.getByRole("dialog")).not.toHaveAttribute("data-lg-lens");
    unmount();

    asChromium();
    setGlassLens(true);
    render(<Dialog />, { wrapper });
    expect(screen.getByRole("dialog")).toHaveAttribute("data-lg-lens", "active");
  });
});

describe("Glass lens switch in Settings", () => {
  it("is hidden where the browser cannot draw the lens", () => {
    render(<GlassControls />, { wrapper });
    expect(screen.queryByRole("switch", { name: "Glass lens" })).toBeNull();
  });

  it("turns the lens on and off in Chromium", async () => {
    const user = userEvent.setup();
    asChromium();
    render(<GlassControls />, { wrapper });
    const toggle = screen.getByRole("switch", { name: "Glass lens" });
    expect(toggle).not.toBeChecked();
    expect(toggle).toHaveAccessibleDescription(/side panel and dialogs/i);
    await user.click(toggle);
    expect(toggle).toBeChecked();
    expect(localStorage.getItem(GLASS_LENS_KEY)).toBe("on");
  });

  it("is off and says why while the system asks for less motion", () => {
    asChromium();
    setGlassLens(true);
    stubMedia({ "(prefers-reduced-motion: reduce)": true });
    render(<GlassControls />, { wrapper });
    const toggle = screen.getByRole("switch", { name: "Glass lens" });
    expect(toggle).not.toBeChecked();
    expect(toggle).toBeDisabled();
    expect(toggle).toHaveAccessibleDescription(/less motion or less transparency/i);
  });
});

describe("glass.css", () => {
  const glass = readFileSync("src/styles/glass.css", "utf8");

  it("draws the side panel through the lens only while it is active", () => {
    expect(glass).toMatch(
      /\.app-nav\[data-glass-lens="active"\] \{\s*-webkit-backdrop-filter: var\(--lg-lens-filter\);\s*backdrop-filter: var\(--lg-lens-filter\);/,
    );
  });

  it("leaves out the colour split on the app's lens panes", () => {
    expect(glass).toMatch(/:is\(\.app-nav, \.lg-dialog-content\) \{\s*--lg-lens-dispersion: 0;/);
  });
});
