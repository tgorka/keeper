/** What the page says about where its words are (design §7): its lamp, and what can be done about a notice. */
import type { LampState } from "@/components/ui/lamp";
import { lampWords } from "@/lib/keeperbook/session/sentences";
import type { PageNotice, PageSessionState } from "@/lib/keeperbook/types";

export interface SaveLabel {
  readonly lamp: LampState;
  readonly words: string;
}

/** The session waits before it calls a save slow, so what it says here is said at once. */
export function saveLabel(state: PageSessionState): SaveLabel {
  const words = lampWords(state);
  if (state.save === "failed") return { lamp: "fault", words: words ?? "Not saved" };
  if (state.save === "full") return { lamp: "idle", words: words ?? "Page is full" };
  if (state.notice === "syncing" || state.save === "saving" || state.save === "unsaved") {
    return { lamp: "working", words: words ?? "Saving…" };
  }
  if (!state.writable)
    return { lamp: "idle", words: words === "Saved" ? "Read only" : (words ?? "Read only") };
  return { lamp: state.save === "saved" && state.live ? "live" : "idle", words: words ?? "Saved" };
}

export type NoticeAction = "new_page" | "continue" | "keep" | "retry" | "copy" | "close";

export const ACTION_WORDS: Readonly<Record<NoticeAction, string>> = {
  new_page: "New page",
  continue: "Continue on a new page",
  keep: "Keep writing",
  retry: "Try again",
  copy: "Save a copy",
  close: "Close",
};

export interface Notice {
  readonly kind: PageNotice | "unread";
  readonly tone: "warning" | "fault";
  readonly words: string;
  readonly actions: readonly NoticeAction[];
}

const NOTICES: Readonly<Record<PageNotice, Pick<Notice, "tone" | "actions"> | null>> = {
  // Said by the lamp alone.
  syncing: null,
  nearly_full: { tone: "warning", actions: ["new_page", "keep"] },
  full: { tone: "warning", actions: ["continue", "keep"] },
  busy: { tone: "warning", actions: ["continue", "retry"] },
  too_large: { tone: "fault", actions: ["continue", "copy"] },
  role_lost: { tone: "fault", actions: ["copy"] },
  outdated: { tone: "fault", actions: ["retry"] },
  no_writer: { tone: "warning", actions: ["retry"] },
  conflict: { tone: "fault", actions: ["copy", "retry"] },
  deleted: { tone: "fault", actions: ["copy"] },
  not_held: { tone: "fault", actions: ["retry"] },
  still: { tone: "warning", actions: [] },
  device_unread: { tone: "fault", actions: ["retry"] },
  device_failed: { tone: "fault", actions: ["retry"] },
  failed: { tone: "fault", actions: ["retry"] },
};

export function pageNotice(state: PageSessionState): Notice | null {
  const { notice: kind, message, peers } = state;
  const known = kind === null ? null : NOTICES[kind];
  if (kind === null || known === null || message === null) return null;
  const [writer] = peers;
  // The one who writes is named when they are known.
  const words =
    kind === "busy" && writer !== undefined
      ? message.replace(/^Someone else/, () => writer.name)
      : message;
  return { kind, words, ...known };
}

/** What is told only to whoever writes: how much more fits, and where unsent work stands. */
export const TO_A_WRITER: ReadonlySet<Notice["kind"]> = new Set([
  "nearly_full",
  "full",
  "busy",
  "too_large",
  "role_lost",
  "no_writer",
  "conflict",
]);

/** Lines of the page that keeper cannot read are kept as they are and are not drawn; the person has to know (§6). */
export const UNREAD_NOTICE: Notice = {
  kind: "unread",
  tone: "warning",
  words: "Some parts of this page can’t be shown.",
  actions: ["close"],
};

/** `{title} · {n}`: the next number after the title's own. */
export function continuedTitle(title: string): string {
  const numbered = /^(.*) · (\d{1,4})$/.exec(title);
  return numbered === null
    ? `${title} · 2`
    : `${numbered[1]} · ${Number.parseInt(numbered[2], 10) + 1}`;
}
