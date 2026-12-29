// The very first thing the page does: put on the look that was chosen, before anything is drawn,
// so a light window never shows dark for a moment (and a dark look.json never flashes light).
(function () {
  var choice = null;
  try { choice = JSON.parse(localStorage.getItem("theme")); } catch (e) {}
  if (choice !== "dark" && choice !== "light" && choice !== "system") {
    choice = typeof window.__LS_INITIAL_THEME === "string" ? window.__LS_INITIAL_THEME : null;
  }
  // Light unless the user chose otherwise: dark, or the same as the OS.
  var dark = choice === "dark";
  if (choice === "system") { try { dark = !!window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches; } catch (e) {} }
  document.documentElement.dataset.theme = dark ? "dark" : "light";

  // Cross-platform clipboard fallback for WKWebView (macOS) & WebKitGTK (Linux):
  // on custom `lscode://` origins, Web Clipboard writeText may be missing or rejected, so fall back
  // transparently to LS Code's native OS clipboard IPC (`pbcopy` / `wl-copy` / `xclip` / `xsel`).
  try {
    var nativeCopy = function (text) {
      if (window.ipc && typeof window.ipc.postMessage === "function") {
        window.ipc.postMessage(JSON.stringify({ t: "copy", text: String(text == null ? "" : text) }));
        return Promise.resolve();
      }
      return Promise.reject(new Error("Clipboard unavailable"));
    };
    var clip = navigator.clipboard;
    if (clip && typeof clip.writeText === "function") {
      var origWrite = clip.writeText.bind(clip);
      try {
        clip.writeText = function (text) {
          return origWrite(text).catch(function () { return nativeCopy(text); });
        };
      } catch (e) {}
    } else if (typeof navigator === "object") {
      try {
        Object.defineProperty(navigator, "clipboard", {
          configurable: true,
          value: { writeText: nativeCopy }
        });
      } catch (e) {}
    }
  } catch (e) {}
})();
