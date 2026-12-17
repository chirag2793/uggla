import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import axe from "axe-core";
import { IntlProvider } from "react-intl";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MESSAGES } from "../../i18n";
import type { PictureStore } from "../../state/customWallpaper";
import { removeCustomWallpaper, setWallpaper, WALLPAPER_KEY } from "../../state/glassLook";
import { WallpaperPicker } from "./WallpaperPicker";

function memoryStore(): PictureStore & { picture: Blob | null } {
  return {
    picture: null,
    get() {
      return Promise.resolve(this.picture);
    },
    put(picture) {
      this.picture = picture;
      return Promise.resolve();
    },
    remove() {
      this.picture = null;
      return Promise.resolve();
    },
  };
}

function renderPicker(store: PictureStore = memoryStore()) {
  return render(
    <IntlProvider locale="en" messages={MESSAGES.en}>
      <WallpaperPicker store={store} />
    </IntlProvider>,
  );
}

const PNG = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13]);

describe("WallpaperPicker", () => {
  beforeEach(async () => {
    vi.stubGlobal("fetch", vi.fn());
    URL.createObjectURL = vi.fn(() => "blob:http://localhost/picture");
    URL.revokeObjectURL = vi.fn();
    await removeCustomWallpaper(memoryStore());
    localStorage.clear();
    document.documentElement.removeAttribute("data-wallpaper");
    setWallpaper("soft");
    localStorage.clear();
  });

  afterEach(() => {
    vi.unstubAllGlobals();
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

  it("uses a picture of the person's own, says it stays in the browser, and removes it", async () => {
    const user = userEvent.setup();
    const store = memoryStore();
    const { container } = renderPicker(store);
    const upload = screen.getByRole("button", { name: "Use your own picture" });
    expect(upload).toHaveAccessibleDescription(/stays in this browser and is never sent/i);

    await user.upload(
      screen.getByTestId("settings-wallpaper-file"),
      new File([PNG], "me.png", { type: "image/png" }),
    );
    const own = await screen.findByRole("radio", { name: "Your picture" });
    expect(own).toHaveAttribute("aria-checked", "true");
    expect(store.picture).not.toBeNull();
    expect(fetch).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Replace your picture" })).toBeInTheDocument();
    const results = await axe.run(container);
    expect(results.violations).toEqual([]);

    await user.click(screen.getByRole("button", { name: "Remove" }));
    await waitFor(() => {
      expect(screen.queryByRole("radio", { name: "Your picture" })).not.toBeInTheDocument();
    });
    expect(store.picture).toBeNull();
    expect(
      screen.getAllByRole("radio").filter((r) => r.getAttribute("aria-checked") === "true"),
    ).toHaveLength(1);
  });

  it("refuses an SVG with a message, and keeps nothing", async () => {
    const user = userEvent.setup({ applyAccept: false });
    const store = memoryStore();
    renderPicker(store);
    await user.upload(
      screen.getByTestId("settings-wallpaper-file"),
      new File(['<svg xmlns="http://www.w3.org/2000/svg"/>'], "logo.svg", {
        type: "image/svg+xml",
      }),
    );
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "SVG files can't be used as a wallpaper",
    );
    expect(store.picture).toBeNull();
    expect(screen.queryByRole("radio", { name: "Your picture" })).not.toBeInTheDocument();
  });
});
