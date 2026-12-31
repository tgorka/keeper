import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import { AppCrashBoundary } from "./components/app-crash-boundary";
import { SystemTheme } from "./components/system-theme";
import { installGlobalErrorReporting, reportFrontendError } from "./lib/crash-report";
import { installNativeWindowFocus } from "./lib/native-window-focus";
import { ANDROID_FACTS } from "./lib/stores/platform";
import { pinViewport } from "./lib/viewport-pin";
import "./index.css";

installGlobalErrorReporting();
installNativeWindowFocus();
pinViewport();
if (ANDROID_FACTS !== null) {
  void import("./lib/system-bars").then(({ followSystemBars }) => followSystemBars());
}

ReactDOM.createRoot(document.getElementById("root") as HTMLElement, {
  // Only reached when the boundary itself fails; the boundary reports its own.
  onUncaughtError: (error, info) => {
    reportFrontendError("root", error, info.componentStack ?? null);
  },
}).render(
  <React.StrictMode>
    <SystemTheme>
      <AppCrashBoundary>
        <App />
      </AppCrashBoundary>
    </SystemTheme>
  </React.StrictMode>,
);
