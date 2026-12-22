// Sets the stored theme on <html> before the first paint. Served as is (not minified), so keep it
// short; why it exists and what it must match: src/__tests__/themeBoot.test.ts.
(function () {
  var root = document.documentElement;
  var THEMES = ["glass-light", "glass-dark", "high-contrast"];
  // Choices stored by earlier versions (src/tokens/themes.ts, storedThemeChoice).
  var EARLIER = { light: "glass-light", dark: "glass-dark" };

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

  function systemTheme() {
    if (typeof window.matchMedia !== "function") {
      return "glass-light";
    }
    if (matches("(prefers-contrast: more)")) {
      return "high-contrast";
    }
    return matches("(prefers-color-scheme: dark)") ? "glass-dark" : "glass-light";
  }

  var choice = read("uggla.theme");
  if (Object.prototype.hasOwnProperty.call(EARLIER, choice)) {
    choice = EARLIER[choice];
  }
  var theme = THEMES.indexOf(choice) !== -1 ? choice : systemTheme();
  root.setAttribute("data-theme", theme);
  root.setAttribute("data-lg-theme", theme === "glass-dark" ? "dark" : "light");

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
