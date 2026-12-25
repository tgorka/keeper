/**
 * Loads `InboxDropHost` once the River map has drawn, in a chunk of its own (`AFTER_MAP` in
 * `check:journey-chunks`), matching `LaterSpike` so opening the map stays under 120 KB gzip.
 */
import { useEffect, useSyncExternalStore } from "react";
import { logFailure } from "@/lib/failure";
import type { InboxDropHostProps } from "./inbox-drop-host";
import { pressedPart } from "./pressed";

export const INBOX_DROP = pressedPart("Inbox drop", () =>
  import("./inbox-drop-host").then((module) => module.InboxDropHost),
);

const logDropLoad = logFailure("journey.inboxDropLoad");

export function LaterInboxDrop(props: InboxDropHostProps) {
  const Host = useSyncExternalStore(INBOX_DROP.subscribe, INBOX_DROP.get);
  useEffect(() => {
    if (INBOX_DROP.get() !== null) return;
    // A paste before the first frame can hurry the host along. Only the
    // host needs to read the clipboard and check an address.
    let timer: ReturnType<typeof setTimeout> | undefined;
    const loadNow = () => void INBOX_DROP.load().catch(logDropLoad);
    const frame = requestAnimationFrame(() => {
      timer = setTimeout(loadNow);
    });
    window.addEventListener("paste", loadNow);
    return () => {
      cancelAnimationFrame(frame);
      clearTimeout(timer);
      window.removeEventListener("paste", loadNow);
    };
  }, []);
  return Host === null ? null : <Host {...props} />;
}
