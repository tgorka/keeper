// shell_e2e.rs's helpers in keeper's main window (a debug build evaluates the
// file `KEEPER_TEST_WEBVIEW_SCRIPT` names once each page has loaded). The test
// prepends `const E2E = {…};` and one of `skip.js` / `tabs.js`. What the page
// says reaches the window's log through `frontend_error_report` (source
// `e2e.probe`), which the test reads from the process's stderr.
// biome-ignore lint/correctness/noUnusedVariables: skip.js and tabs.js follow it in one script.
const e2e = (() => {
  const invoke = (cmd, args) => window.__TAURI_INTERNALS__.invoke(cmd, args ?? {});
  const say = (message) =>
    invoke("frontend_error_report", {
      source: "e2e.probe",
      message,
      stack: null,
      componentStack: null,
    }).catch(() => {});
  const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
  async function until(probe, ms) {
    const end = Date.now() + ms;
    for (;;) {
      const value = probe();
      if (value || Date.now() > end) {
        return value;
      }
      await wait(100);
    }
  }
  /** Which screen App draws: its landmarks, as `App.tsx` renders them. */
  function screen() {
    if (document.querySelector('section[aria-label="First-run setup"]')) return "wizard";
    if (document.querySelector('[role="status"][aria-label="Loading keeper"]')) return "splash";
    if (document.getElementById("at-rest-encryption")) return "posture";
    if (document.querySelector('[aria-labelledby="login-offers-title"], input[type="password"]'))
      return "login";
    if (document.querySelector('[role="alert"]')) return "alert";
    if (document.querySelector("nav, [role=navigation], main")) return "shell";
    return document.body?.innerText.trim() ? "other" : "blank";
  }
  const text = () =>
    document.body ? document.body.innerText.replace(/\s+/g, " ").slice(0, 160) : "";
  async function settled(ms) {
    await until(() => document.readyState === "complete", ms);
    return until(() => {
      const now = screen();
      return now !== "splash" && now !== "blank" ? now : null;
    }, ms);
  }
  function button(name, scope) {
    return [...(scope ?? document).querySelectorAll("button")].find(
      (b) => b.textContent.trim() === name,
    );
  }
  return { invoke, say, wait, until, screen, text, settled, button };
})();
