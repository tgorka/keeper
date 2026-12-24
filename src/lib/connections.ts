/**
 * What a connection's state is called (D-88), for the two that say it: its section of Settings and its
 * row under Sync on the map. Pure: every fact is Rust's (`keeper_settings::connections`), when a run is
 * due and since when it is late among them; a time is only written out here, never compared.
 */
import { countLabel } from "@/lib/count-label";
import type { ConnectionDocumentVm } from "@/lib/ipc/gen/ConnectionDocumentVm";
import type { ConnectionLastVm } from "@/lib/ipc/gen/ConnectionLastVm";
import type { ConnectionVm } from "@/lib/ipc/gen/ConnectionVm";

export const PROVIDER_NAME: Record<ConnectionDocumentVm["provider"], string> = {
  github: "GitHub",
  google: "Google",
  omi: "Omi",
};

export const EVERY_WORDS: Record<ConnectionDocumentVm["every"], string> = {
  "15m": "every 15 minutes",
  "1h": "every hour",
  "1d": "every day",
  manual: "only when asked",
};

/** A moment in the reader's own way: `21 Dec, 09:00`. */
export const momentWords = (ms: number): string =>
  new Intl.DateTimeFormat(undefined, {
    day: "numeric",
    month: "short",
    hour: "2-digit",
    minute: "2-digit",
  }).format(ms);

const FILES = { one: "file", many: "files" };

/** `3 added, 1 changed`; `null` where it brought and sent nothing. */
function countsWords({ counts }: ConnectionLastVm): string | null {
  if (counts === null) return null;
  const said = (["added", "changed", "removed", "sent"] as const)
    .filter((of) => counts[of] > 0)
    .map((of) => `${counts[of].toLocaleString("en-US")} ${of}`);
  if (said.length > 0) return said.join(", ");
  return counts.unchanged > 0 ? `${countLabel(counts.unchanged, FILES)} unchanged` : null;
}

/** How the last run ended, and what it did. */
export function lastWords(last: ConnectionLastVm): string {
  const counts = countsWords(last);
  switch (last.end) {
    case "failed":
      return [`Failed. ${last.why ?? ""}`.trim(), last.told].filter(Boolean).join(" ");
    case "cancelled":
      return "Cancelled";
    case "partial":
      return counts === null ? "Not all of it came" : `Not all of it came: ${counts}`;
    case "done":
      return counts ?? "Nothing new";
  }
}

/** Its state, by what matters most: `late`, `failed` and `unread` need a person. */
export interface ConnectionState {
  kind: "unread" | "unknown" | "running" | "late" | "waiting" | "failed" | "idle";
  words: string;
}

export function connectionState(
  { document, unread, runs }: ConnectionVm,
  current: boolean,
): ConnectionState {
  const heard = (words: string) => (current ? words : `As last heard: ${words}`);
  if (document === null) {
    return { kind: "unread", words: unread?.sentence ?? "This keeper cannot read it." };
  }
  if (runs === null) return { kind: "unknown", words: "Its runs are not on this device yet." };
  const { open, last, noRun, dueMs, due, lateSinceMs } = runs;
  if (open?.state === "running") {
    return {
      kind: "running",
      words: heard(`Running on ${open.runner} since ${momentWords(open.sinceMs)}`),
    };
  }
  if (lateSinceMs !== null) {
    // What is known is that it did not start: it may be gone, or at another connection for hours.
    const words = `Late since ${momentWords(lateSinceMs)}: ${document.runner} has not started it`;
    return { kind: "late", words };
  }
  if (open !== null) {
    const words =
      open.state === "sending"
        ? "Asked for, and on its way to the server"
        : `Waits for ${open.runner} since ${momentWords(open.sinceMs)}`;
    return { kind: "waiting", words: heard(words) };
  }
  const next =
    document.every === "manual"
      ? "Runs only when asked"
      : dueMs === null
        ? null
        : `${due ? "Due since" : "Next run"} ${momentWords(dueMs)}`;
  const failed = last?.end === "failed";
  const words = [failed ? "Failed." : noRun, next].filter((part) => part !== null).join(" ");
  return { kind: failed ? "failed" : "idle", words: heard(words || "Not known") };
}
