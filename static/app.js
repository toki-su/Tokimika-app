// Tomika Korea — theme (shared key with the landing) and confirmations for dangerous admin actions.
(() => {
  const root = document.documentElement;
  const apply = theme => { root.dataset.theme = theme; };
  let theme = "light";
  try {
    const saved = localStorage.getItem("tomika-theme");
    theme = saved === "dark" || saved === "light" ? saved : (matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light");
  } catch (_) { /* storage unavailable */ }
  apply(theme);
  document.addEventListener("click", event => {
    const toggle = event.target.closest("[data-theme-toggle]");
    if (!toggle) return;
    theme = root.dataset.theme === "dark" ? "light" : "dark";
    apply(theme);
    toggle.setAttribute("aria-label", theme === "dark" ? "Включить светлую тему" : "Включить тёмную тему");
    try { localStorage.setItem("tomika-theme", theme); } catch (_) { /* ignore */ }
  });
  document.addEventListener("submit", event => {
    const message = event.target.dataset.confirm;
    if (message && !window.confirm(message)) event.preventDefault();
  });
  // Selects that submit their form on change (admin role switcher) keep a button for no-JS use.
  document.addEventListener("change", event => {
    if (event.target.matches("select[data-autosubmit]")) event.target.form.requestSubmit();
  });
})();
