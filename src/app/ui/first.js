// The very first thing the page does: put on the look that was chosen, before anything is drawn,
// so a light window never shows dark for a moment (and a dark look.json never flashes light).
(function () {
  var choice = null;
  try { choice = JSON.parse(localStorage.getItem("theme")); } catch (e) {}
  if (choice !== "dark" && choice !== "light" && choice !== "system") {
    choice = typeof window.__LS_INITIAL_THEME === "string" ? window.__LS_INITIAL_THEME : null;
  }
  // Light unless the user chose otherwise: dark, or the same as Windows.
  var dark = choice === "dark";
  if (choice === "system") { try { dark = !!window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches; } catch (e) {} }
  document.documentElement.dataset.theme = dark ? "dark" : "light";
})();
