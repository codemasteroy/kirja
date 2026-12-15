/* Apply saved theme preference before first paint to prevent flash (CSP-safe external script) */
(function () {
  try {
    var saved = localStorage.getItem("kirja-theme");
    if (saved === "light" || saved === "dark") {
      document.documentElement.setAttribute("data-theme", saved);
    }
  } catch (_) {
    /* ignore storage errors */
  }
})();
