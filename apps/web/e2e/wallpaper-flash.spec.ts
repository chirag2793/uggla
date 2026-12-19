import { expect, test } from "@playwright/test";
import { openApp, resetE2eServer } from "./helpers.ts";

/**
 * The person's own picture is read from IndexedDB after the first paint. Until then the wallpaper
 * layer used to show the theme's plain scene, and then snapped to the picture. It now stays clear
 * until the picture is decoded and fades in.
 */
test("a custom wallpaper does not show the plain scene before the picture", async ({
  page,
  request,
}) => {
  await resetE2eServer(request);
  // A 1 by 1 PNG.
  const png = Buffer.from(
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==",
    "base64",
  );
  await page.addInitScript(() => {
    window.localStorage.setItem("uggla.theme", "glass-light");
  });
  await openApp(page);
  await page.goto("/settings");
  await page
    .getByTestId("settings-wallpaper-file")
    .setInputFiles({ name: "me.png", mimeType: "image/png", buffer: png });
  const html = page.locator("html");
  await expect(html).toHaveAttribute("data-wallpaper", "custom");
  await expect(html).toHaveAttribute("data-wallpaper-picture", "ready");

  // From the next load on, note what the wallpaper layer looks like on every frame.
  await page.addInitScript(() => {
    const w = window as unknown as { samples: Array<[boolean, string | null, string]> };
    w.samples = [];
    const sample = (): void => {
      const root = document.documentElement;
      if ((document.body as HTMLElement | null) !== null) {
        w.samples.push([
          root.getAttribute("data-wallpaper-picture") === "ready",
          root.getAttribute("data-wallpaper"),
          getComputedStyle(document.body, "::before").opacity,
        ]);
      }
      if (w.samples.length < 400) {
        requestAnimationFrame(sample);
      }
    };
    requestAnimationFrame(sample);
  });
  await page.reload();
  await expect(html).toHaveAttribute("data-wallpaper-picture", "ready");
  await expect
    .poll(() => page.evaluate(() => getComputedStyle(document.body, "::before").opacity))
    .toBe("1");

  const samples = await page.evaluate(
    () => (window as unknown as { samples: Array<[boolean, string | null, string]> }).samples,
  );
  // Whether a frame lands before the picture is ready depends on how fast the browser is (WebKit
  // can decode it before the first frame), so this only checks the frames there are: every one
  // before the picture was ready had a clear layer, not the plain scene.
  const before = samples.filter(([ready, wallpaper]) => !ready && wallpaper === "custom");
  expect(before.filter(([, , opacity]) => opacity !== "0")).toEqual([]);

  // The same rule without depending on timing: with the picture not ready the layer is clear,
  // and it shows once the picture is ready.
  await page.addStyleTag({ content: "body::before { transition: none !important; }" });
  const opacityWith = (ready: boolean): Promise<string> =>
    page.evaluate((isReady) => {
      const root = document.documentElement;
      if (isReady) {
        root.setAttribute("data-wallpaper-picture", "ready");
      } else {
        root.removeAttribute("data-wallpaper-picture");
      }
      return getComputedStyle(document.body, "::before").opacity;
    }, ready);
  expect(await opacityWith(false)).toBe("0");
  expect(await opacityWith(true)).toBe("1");
});
