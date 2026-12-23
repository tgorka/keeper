/**
 * The messages window's entry (D-52; Companion E05 S2): keeper's messenger in a window of its own.
 *
 * `messages_window.rs` builds the window at `messages.html?window=…&account=…&room=…`. Deliberately thin, like
 * `journey-main.tsx`: no sync, hotkeys, deep links, updates, inbox or bridge health, which are keeper's
 * app window's and of which Rust keeps one each. No module of `src/components/graph-journey/` is in its
 * initial chunk (`check:journey-chunks`).
 */
import React from "react";
import ReactDOM from "react-dom/client";
import { SystemTheme } from "@/components/system-theme";
import { goTo, hearing, MessagesWindow, roomOf } from "@/lib/contributions/messages-window";
import { installGlobalErrorReporting, reportFrontendError } from "@/lib/crash-report";
import { logFailure } from "@/lib/failure";
import { messagesReady } from "@/lib/ipc/messenger/window";
import { readRoomAgain } from "@/lib/stores/one-room";
import "./index.css";

installGlobalErrorReporting();

const first = roomOf(window.location.search);
if (first !== null) void goTo(first);

const root = ReactDOM.createRoot(document.getElementById("root") as HTMLElement, {
  onUncaughtError: (error, info) => {
    reportFrontendError("root", error, info.componentStack ?? null);
  },
});
root.render(
  <React.StrictMode>
    <SystemTheme>
      <MessagesWindow />
    </SystemTheme>
  </React.StrictMode>,
);

// Outside React, so a page that could not draw still closes: keeper asks it before the window goes.
// What happened to the chat before it listened, nobody told it: it reads that again.
messagesReady(hearing(() => root.unmount())).then(readRoomAgain, logFailure("messages.ready"));
