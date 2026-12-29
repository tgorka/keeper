/**
 * Loads `InboxDropHost` once the River map has drawn, in a chunk of its own (`AFTER_MAP` in
 * `check:journey-chunks`), matching `LaterSpike` so opening the map stays under 120 KB gzip.
 */
import { useEffect, useSyncExternalStore } from "react";
import { logFailure } from "@/lib/failure";
import type { InboxDropHostProps } from "./inbox-drop-host";
import { pressedPart } from "./pressed";

/** Fast check for a pasted URI scheme (`scheme://`) so opening the map never bundles `sources/program.ts`; `use-inbox-drop.ts` validates with `oneAddress`. */
const LOOKS_LIKE_ADDRESS = /^[a-z][a-z0-9+.-]*:\/\//i;

export const INBOX_DROP = pressedPart("Inbox drop", () =>
  import("./inbox-drop-host").then((module) => module.InboxDropHost),
);

const logDropLoad = logFailure("journey.inboxDropLoad");

export function LaterInboxDrop(props: InboxDropHostProps) {
  const Host = useSyncExternalStore(INBOX_DROP.subscribe, INBOX_DROP.get);
  useEffect(() => {
    if (INBOX_DROP.get() !== null) return;
    // Load after the map's first frame, or immediately on a paste of an address.
    let timer: ReturnType<typeof setTimeout> | undefined;
    const loadNow = () => void INBOX_DROP.load().catch(logDropLoad);
    const frame = requestAnimationFrame(() => {
      timer = setTimeout(loadNow);
    });
    const earlyPaste = (ev: ClipboardEvent) => {
      if (LOOKS_LIKE_ADDRESS.test((ev.clipboardData?.getData("text/plain") ?? "").trim())) {
        loadNow();
      }
    };
    window.addEventListener("paste", earlyPaste);
    return () => {
      cancelAnimationFrame(frame);
      clearTimeout(timer);
      window.removeEventListener("paste", earlyPaste);
    };
  }, []);
  return Host === null ? null : <Host {...props} />;
}
