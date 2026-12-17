/*
 * Runs before the first paint (a plain script in <head>, so it blocks until it has run), and puts
 * the stored theme and glass look on <html>. Without it the page would paint once with no theme,
 * then switch when the app starts. It is a file, not inline, because the CSP allows no inline
 * script.
 *
 * It mirrors resolveThemeChoice (src/tokens/themes.ts) and applyGlassLook
 * (src/state/glassLook.ts). src/__tests__/themeBoot.test.ts runs this file next to them and
 * checks they agree, so change them together.
 */
(function () {
  var root = document.documentElement;
  var THEMES = ["light", "dark", "high-contrast", "glass-light", "glass-dark"];
  var WALLPAPERS = ["lagoon", "daybreak", "meadow", "orchid", "borealis", "soft", "custom"];

  function read(key) {
    try {
      return window.localStorage.getItem(key);
    } catch {
      return null;
    }
  }

  function matches(query) {
    return typeof window.matchMedia === "function" && window.matchMedia(query).matches;
  }

  function systemTheme(glass) {
    if (typeof window.matchMedia !== "function") {
      return glass ? "glass-light" : "light";
    }
    if (matches("(prefers-contrast: more)")) {
      return "high-contrast";
    }
    var dark = matches("(prefers-color-scheme: dark)");
    if (glass) {
      return dark ? "glass-dark" : "glass-light";
    }
    return dark ? "dark" : "light";
  }

  var choice = read("uggla.theme");
  var theme;
  if (THEMES.indexOf(choice) !== -1) {
    theme = choice;
  } else if (choice === "system") {
    theme = systemTheme(false);
  } else {
    // Nothing stored (or "auto"): glass that follows the system.
    theme = systemTheme(true);
  }
  root.setAttribute("data-theme", theme);
  root.setAttribute("data-lg-theme", theme === "dark" || theme === "glass-dark" ? "dark" : "light");

  var wallpaper = read("uggla.wallpaper");
  root.setAttribute("data-wallpaper", WALLPAPERS.indexOf(wallpaper) !== -1 ? wallpaper : "lagoon");

  var menus = read("uggla.glass-menus");
  root.setAttribute("data-glass-menus", menus === "off" ? "off" : "on");

  var stored = read("uggla.glass-strength");
  var strength = stored === null ? NaN : Number(stored);
  strength = isFinite(strength) ? Math.min(Math.max(strength, 0), 1) : 0.75;
  root.style.setProperty("--glass-strength", String(strength));
})();
