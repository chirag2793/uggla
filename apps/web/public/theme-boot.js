// Sets the stored theme on <html> before the first paint. Served as is (not minified), so keep it
// short; why it exists and what it must match: src/__tests__/themeBoot.test.ts.
(function () {
  var root = document.documentElement;
  var THEMES = ["light", "dark", "high-contrast", "glass-light", "glass-dark"];
  var LOOKS = ["arctic", "obsidian", "fjord", "iris"];
  var WALLPAPERS = [
    "arctic",
    "obsidian",
    "fjord",
    "iris",
    "daybreak",
    "meadow",
    "orchid",
    "borealis",
    "soft",
    "custom",
  ];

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
    theme = systemTheme(true);
  }
  root.setAttribute("data-theme", theme);
  root.setAttribute("data-lg-theme", theme === "dark" || theme === "glass-dark" ? "dark" : "light");

  var look = read("uggla.look");
  root.setAttribute("data-look", LOOKS.indexOf(look) !== -1 ? look : "arctic");

  var wallpaper = read("uggla.wallpaper");
  root.setAttribute("data-wallpaper", WALLPAPERS.indexOf(wallpaper) !== -1 ? wallpaper : "arctic");

  var menus = read("uggla.glass-menus");
  root.setAttribute("data-glass-menus", menus === "off" ? "off" : "on");

  root.setAttribute("data-wallpaper-drift", read("uggla.wallpaper-drift") === "on" ? "on" : "off");

  var stored = read("uggla.glass-strength");
  var strength = stored === null ? NaN : Number(stored);
  strength = isFinite(strength) ? Math.min(Math.max(strength, 0), 1) : 0.75;
  root.style.setProperty("--glass-strength", String(strength));

  var lgPrefs = {};
  try {
    var rawLg = read("glassy-ui-preferences");
    if (rawLg) {
      lgPrefs = JSON.parse(rawLg) || {};
    }
  } catch {
    lgPrefs = {};
  }
  var reduceMotion = matches("(prefers-reduced-motion: reduce)");
  var reduceTransparency = matches("(prefers-reduced-transparency: reduce)");
  var coarse = matches("(pointer: coarse)");
  var lowMem = typeof window.navigator !== "undefined" && window.navigator.deviceMemory <= 4;
  var autoQuality =
    reduceTransparency || lowMem ? "low" : coarse || reduceMotion ? "medium" : "high";

  var mode = lgPrefs.mode === "tinted" ? "tinted" : "clear";
  var quality =
    lgPrefs.quality === "low" || lgPrefs.quality === "medium" || lgPrefs.quality === "high"
      ? lgPrefs.quality
      : autoQuality;
  var rm = typeof lgPrefs.reduceMotion === "boolean" ? lgPrefs.reduceMotion : reduceMotion;
  var rt =
    typeof lgPrefs.reduceTransparency === "boolean"
      ? lgPrefs.reduceTransparency
      : reduceTransparency;

  root.setAttribute("data-lg-mode", mode);
  root.setAttribute("data-lg-quality", quality);
  root.setAttribute("data-ug-reduce-motion", rm ? "1" : "0");
  root.setAttribute("data-ug-reduce-transparency", rt ? "1" : "0");
})();
