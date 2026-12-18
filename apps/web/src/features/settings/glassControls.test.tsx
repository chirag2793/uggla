import { readFileSync } from "node:fs";
import { fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import axe from "axe-core";
import { IntlProvider } from "react-intl";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { MESSAGES } from "../../i18n";
import {
  GLASS_MENUS_KEY,
  GLASS_STRENGTH_KEY,
  readGlassStrength,
  setGlassMenus,
  setGlassStrength,
} from "../../state/glassLook";
import { GlassControls } from "./GlassControls";

function renderControls() {
  return render(
    <IntlProvider locale="en" messages={MESSAGES.en}>
      <GlassControls />
    </IntlProvider>,
  );
}

describe("GlassControls", () => {
  const root = document.documentElement;

  beforeEach(() => {
    setGlassStrength(0.75);
    setGlassMenus(true);
    localStorage.clear();
  });

  afterEach(() => {
    root.removeAttribute("data-glass-menus");
    root.removeAttribute("data-wallpaper");
    root.style.removeProperty("--glass-strength");
  });

  it("sets Glass strength on the page and keeps it in this browser", async () => {
    const { container } = renderControls();
    const slider = screen.getByRole("slider", { name: "Glass strength" });
    expect(slider).toHaveValue("75");
    expect(slider).toHaveAttribute("aria-valuetext", "75% clear");
    expect(slider).toHaveAccessibleDescription(/text stays readable at every setting/i);

    fireEvent.change(slider, { target: { value: "20" } });
    expect(localStorage.getItem(GLASS_STRENGTH_KEY)).toBe("0.2");
    expect(root.style.getPropertyValue("--glass-strength")).toBe("0.2");
    expect(slider).toHaveAttribute("aria-valuetext", "20% clear");

    const results = await axe.run(container);
    expect(results.violations).toEqual([]);
  });

  it("turns glass menus off and on", async () => {
    const user = userEvent.setup();
    renderControls();
    const toggle = screen.getByRole("switch", { name: "Glass menus" });
    expect(toggle).toBeChecked();
    expect(root).toHaveAttribute("data-glass-menus", "on");
    await user.click(toggle);
    expect(toggle).not.toBeChecked();
    expect(root).toHaveAttribute("data-glass-menus", "off");
    expect(localStorage.getItem(GLASS_MENUS_KEY)).toBe("off");
  });

  it("keeps a stored strength between 0 and 1", () => {
    localStorage.setItem(GLASS_STRENGTH_KEY, "7");
    expect(readGlassStrength()).toBe(1);
    localStorage.setItem(GLASS_STRENGTH_KEY, "-1");
    expect(readGlassStrength()).toBe(0);
    localStorage.setItem(GLASS_STRENGTH_KEY, "clear");
    expect(readGlassStrength()).toBe(0.75);
  });
});

describe("reduced transparency", () => {
  // The system setting and Glassy UI's own switch both make every pane and menu solid.
  const glass = readFileSync("src/styles/glass.css", "utf8");
  const media = glass.slice(glass.indexOf("@media (prefers-reduced-transparency: reduce)"));
  const attribute = glass.slice(
    glass.indexOf(':root[data-theme^="glass"][data-lg-reduce-transparency="1"] {'),
  );

  it.each([
    ["the system setting", media],
    ["Glassy UI's switch", attribute],
  ])("keeps panes and menus solid with %s", (_name, block) => {
    const rules = block.slice(0, block.indexOf("}"));
    for (const name of ["--glass-pane", "--glass-pane-strong", "--nav-bg", "--glass-menu"]) {
      expect(rules).toContain(`${name}: var(--glass-pane-solid);`);
    }
    expect(rules).toContain("--glass-menu-filter: none;");
    expect(block).toMatch(/backdrop-filter: none !important;/);
  });
});
