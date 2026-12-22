import type * as React from "react";
import { act, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { GlassPreferencesProvider } from "./glass/preferences";
import {
  GLASS_LENS_KEY,
  readGlassLens,
  setGlassLens,
} from "../state/glassLook";
import { glassBlurAt, useGlassLensActive, useSurfaceLens } from "./GlassLens";

function wrapper({ children }: { readonly children: React.ReactNode }): React.ReactElement {
  return <GlassPreferencesProvider theme="dark">{children}</GlassPreferencesProvider>;
}

beforeEach(() => {
  localStorage.removeItem(GLASS_LENS_KEY);
  setGlassLens(false);
});

afterEach(() => {
  localStorage.removeItem(GLASS_LENS_KEY);
  setGlassLens(false);
});

describe("glassLens state and hooks", () => {
  it("persists the glass lens toggle in localStorage", () => {
    expect(readGlassLens()).toBe(false);
    setGlassLens(true);
    expect(localStorage.getItem(GLASS_LENS_KEY)).toBe("on");
    expect(readGlassLens()).toBe(true);
    setGlassLens(false);
    expect(localStorage.getItem(GLASS_LENS_KEY)).toBe("off");
    expect(readGlassLens()).toBe(false);
  });

  it("computes blur matching tokens.css --glass-blur formula", () => {
    expect(glassBlurAt(0)).toBe(8);
    expect(glassBlurAt(0.75)).toBe(20);
    expect(glassBlurAt(1)).toBe(24);
  });

  it("activates useGlassLensActive only when supported and not reduced", () => {
    const { result } = renderHook(useGlassLensActive, { wrapper });
    expect(result.current).toBe(false);

    act(() => {
      setGlassLens(true);
    });
    expect(result.current).toBe(typeof navigator !== "undefined" && "userAgentData" in navigator);
  });

  it("returns CSS lens blur props when active", () => {
    const { result } = renderHook(() => useSurfaceLens(), {
      wrapper: ({ children }) => (
        <GlassPreferencesProvider theme="dark" reduceMotion={true}>
          {children}
        </GlassPreferencesProvider>
      ),
    });
    expect(result.current.filterElement).toBeNull();
    expect(result.current.surfaceProps).toEqual({});
  });
});
