/**
 * The messages window's entry (D-52; Companion E05 S2): keeper's messenger in a window of its own.
 *
 * `messages_window.rs` builds the window at `messages.html?account=…&room=…`. Deliberately thin, like
 * `journey-main.tsx`: no sync, hotkeys, deep links, updates, inbox or bridge health, which are keeper's
 * app window's and of which Rust keeps one each. No module of `src/components/graph-journey/` is in its
 * initial chunk (`check:journey-chunks`).
 */
import { getCurrentWindow } from "@tauri-apps/api/window";
import React from "react";
import ReactDOM from "react-dom/client";
import { AppCrashBoundary } from "@/components/app-crash-boundary";
import { SystemTheme } from "@/components/system-theme";
import {
  goTo,
  MessagesWindow,
  mayClose,
  putAway,
  roomOf,
} from "@/lib/contributions/messages-window";
import { installGlobalErrorReporting, reportFrontendError } from "@/lib/crash-report";
import { logFailure } from "@/lib/failure";
import "./index.css";

installGlobalErrorReporting();

const first = roomOf(window.location.search);
if (first !== null) goTo(first);

const root = ReactDOM.createRoot(document.getElementById("root") as HTMLElement, {
  onUncaughtError: (error, info) => {
    reportFrontendError("root", error, info.componentStack ?? null);
  },
});
const leave = () => putAway(() => root.unmount());
const close = () => {
  leave()
    .then(() => getCurrentWindow().destroy())
    .catch(logFailure("messages.close"));
};

root.render(
  <React.StrictMode>
    <SystemTheme>
      <AppCrashBoundary>
        <MessagesWindow onClose={close} />
      </AppCrashBoundary>
    </SystemTheme>
  </React.StrictMode>,
);

// Outside React, so a page that could not draw still closes. Tauri destroys the window after it.
getCurrentWindow()
  .onCloseRequested(async (event) => {
    if (mayClose()) await leave();
    else event.preventDefault();
  })
  .catch(logFailure("messages.listenClose"));
