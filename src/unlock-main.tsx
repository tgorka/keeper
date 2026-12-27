import "@fontsource-variable/instrument-sans";
import "@fontsource-variable/jetbrains-mono";
import "@/index.css";

import React from "react";
import ReactDOM from "react-dom/client";
import { UnlockScreen } from "@/components/lock/unlock-screen";

/**
 * Isolated entry point for `unlock.html` (`unlock_mode`, Story 2.5).
 *
 * Imports ZERO app stores, ZERO `@/lib/ipc/client`, ZERO crash-reporting /
 * telemetry modules, and ZERO `localStorage` theme providers.
 */
const root = document.getElementById("root");
if (root) {
  ReactDOM.createRoot(root).render(
    <React.StrictMode>
      <UnlockScreen />
    </React.StrictMode>,
  );
}
