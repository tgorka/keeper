/** What the page says about where its words are (design §7). Every sentence here is the design's. */
import type { LampState } from "@/components/ui/lamp";
import {
  PAGE_ROOMY_BYTES,
  type PageSaveState,
  type PageSessionState,
} from "@/lib/keeperbook/types";

/** A write that takes longer than this is told; a faster one is not. */
export const SAVING_AFTER_MS = 400;

export interface SaveLabel {
  readonly lamp: LampState;
  readonly words: string;
}

const pending = (save: PageSaveState) => save === "saving" || save === "unsaved";

/** `shown` is the state on the screen, `next` the present one; `true` while it should wait. */
export const waitsToShow = (shown: PageSaveState, next: PageSaveState) =>
  pending(next) && !pending(shown);

/** `rejoined`: the pending changes were written while there was no network. */
export function saveLabel(
  save: PageSaveState,
  state: Pick<PageSessionState, "live" | "writable">,
  rejoined: boolean,
): SaveLabel {
  switch (save) {
    case "saving":
    case "unsaved":
      return { lamp: "working", words: rejoined ? "Syncing…" : "Saving…" };
    case "offline":
      return { lamp: "idle", words: "Offline · Saved on this device" };
    case "failed":
      return { lamp: "fault", words: "Not saved" };
    case "read_only":
      return { lamp: "idle", words: "Read only" };
    case "full":
      return { lamp: "idle", words: "Page is full" };
    case "saved":
      if (!state.writable) return { lamp: "idle", words: "Read only" };
      return state.live
        ? { lamp: "live", words: "Saved" }
        : { lamp: "idle", words: "Only you are editing" };
  }
}

export type NoticeAction = "new_page" | "continue" | "keep" | "retry" | "copy";

export const ACTION_WORDS: Readonly<Record<NoticeAction, string>> = {
  new_page: "New page",
  continue: "Continue on a new page",
  keep: "Keep writing",
  retry: "Try again",
  copy: "Save a copy",
};

export interface Notice {
  readonly kind: "nearly_full" | "full" | "taken" | "role_lost" | "failed" | "message";
  readonly tone: "warning" | "fault";
  readonly words: string;
  readonly actions: readonly NoticeAction[];
}

export function pageNotice(
  state: PageSessionState,
  seen: {
    /** The person could write here since the page was opened. */
    readonly couldWrite: boolean;
    readonly dismissed: ReadonlySet<Notice["kind"]>;
  },
): Notice | null {
  const notice = noticeOf(state, seen.couldWrite);
  return notice === null || seen.dismissed.has(notice.kind) ? null : notice;
}

function noticeOf(state: PageSessionState, couldWrite: boolean): Notice | null {
  const { save, message } = state;
  if (save === "failed") {
    return {
      kind: "failed",
      tone: "fault",
      words: message ?? "Couldn’t save on this device. Keep this page open.",
      actions: message === null ? ["retry"] : ["copy", "retry"],
    };
  }
  if (save === "read_only" && couldWrite) {
    return {
      kind: "role_lost",
      tone: "fault",
      words: message ?? "You can no longer edit this page. Your changes are on this device.",
      actions: ["copy"],
    };
  }
  if (save === "full") {
    if (state.writable) {
      return {
        kind: "full",
        tone: "warning",
        words: "Page is full for live writing. One person can still write here.",
        actions: ["continue", "keep"],
      };
    }
    const writer = state.peers[0]?.name ?? "Someone else";
    return {
      kind: "taken",
      tone: "warning",
      words: `${writer} is writing here. Your changes are on this device.`,
      actions: ["continue", "retry"],
    };
  }
  if (message !== null)
    return { kind: "message", tone: "warning", words: message, actions: ["keep"] };
  if (state.writable && state.bytes >= PAGE_ROOMY_BYTES) {
    return {
      kind: "nearly_full",
      tone: "warning",
      words: "This page is nearly full for live writing.",
      actions: ["new_page", "keep"],
    };
  }
  return null;
}

/** `{title} · {n}`: the next number after the title's own. */
export function continuedTitle(title: string): string {
  const numbered = /^(.*) · (\d{1,4})$/.exec(title);
  return numbered === null
    ? `${title} · 2`
    : `${numbered[1]} · ${Number.parseInt(numbered[2], 10) + 1}`;
}
