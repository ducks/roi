// Theme toggle. Dark is the default; a choice is remembered.
(function () {
  var KEY = "roi-theme";
  var root = document.documentElement;

  try {
    var saved = localStorage.getItem(KEY);
    if (saved === "light" || saved === "dark") {
      root.setAttribute("data-theme", saved);
    }
  } catch (e) {
    // Storage unavailable. Dark remains the default.
  }

  var button = document.querySelector("[data-theme-toggle]");
  if (!button) return;

  button.addEventListener("click", function () {
    var next = root.getAttribute("data-theme") === "light" ? "dark" : "light";
    root.setAttribute("data-theme", next);
    try {
      localStorage.setItem(KEY, next);
    } catch (e) {
      // Not persisting is acceptable.
    }
  });
})();
