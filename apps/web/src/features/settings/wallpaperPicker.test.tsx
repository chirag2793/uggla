import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import axe from "axe-core";
import { IntlProvider } from "react-intl";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { MESSAGES } from "../../i18n";
import { setWallpaper, WALLPAPER_KEY } from "../../state/glassLook";
import { WallpaperPicker } from "./WallpaperPicker";

function renderPicker() {
  return render(
    <IntlProvider locale="en" messages={MESSAGES.en}>
      <WallpaperPicker />
    </IntlProvider>,
  );
}

describe("WallpaperPicker", () => {
  beforeEach(() => {
    localStorage.clear();
    document.documentElement.removeAttribute("data-wallpaper");
    setWallpaper("soft");
    localStorage.clear();
  });

  afterEach(() => {
    document.documentElement.removeAttribute("data-wallpaper");
  });

  it("shows the built-in wallpapers with the soft gradient chosen", async () => {
    const { container } = renderPicker();
    const group = screen.getByRole("radiogroup", { name: "Wallpaper" });
    expect(group).toBeInTheDocument();
    expect(screen.getAllByRole("radio")).toHaveLength(6);
    expect(screen.getByRole("radio", { name: "Soft gradient" })).toHaveAttribute(
      "aria-checked",
      "true",
    );
    const results = await axe.run(container);
    expect(results.violations).toEqual([]);
  });

  it("keeps the choice in this browser and puts it on the page", async () => {
    const user = userEvent.setup();
    renderPicker();
    await user.click(screen.getByRole("radio", { name: "Daybreak" }));
    expect(localStorage.getItem(WALLPAPER_KEY)).toBe("daybreak");
    expect(document.documentElement).toHaveAttribute("data-wallpaper", "daybreak");
    expect(screen.getByRole("radio", { name: "Daybreak" })).toHaveAttribute("aria-checked", "true");
  });

  it("moves between wallpapers with the arrow keys", async () => {
    const user = userEvent.setup();
    renderPicker();
    await user.tab();
    expect(screen.getByRole("radio", { name: "Soft gradient" })).toHaveFocus();
    await user.keyboard("{ArrowRight}");
    // Wraps from the last picture to the first.
    expect(screen.getByRole("radio", { name: "Lagoon" })).toHaveFocus();
    expect(localStorage.getItem(WALLPAPER_KEY)).toBe("lagoon");
    await user.keyboard("{ArrowLeft}");
    expect(localStorage.getItem(WALLPAPER_KEY)).toBe("soft");
  });
});
