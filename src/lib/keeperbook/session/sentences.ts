/** The words of a page's state (DESIGN-keeperbook.md §7), once for the lamp and the notices. */
import type { PageNotice, PageSessionState } from "../types";

export const NOTICE_SENTENCE: Record<PageNotice, string | null> = {
  syncing: null,
  nearly_full: "This page is nearly full for live writing.",
  full: "Page is full for live writing. One person can still write here.",
  busy: "Someone else is writing here. Your changes are on this device.",
  too_large: "This page is too large to save. Your changes are on this device.",
  role_lost: "You can no longer edit this page. Your changes are on this device.",
  outdated:
    "keeper on this device is older than this window and can’t save the page. Update keeper. Your changes are on this device.",
  no_writer: "Nobody on this page can save it now. Your changes are on this device.",
  conflict: "The page changed elsewhere. Your changes are on this device.",
  deleted: "This page was deleted. Your changes are on this device.",
  not_held: "This device can’t save to this drive. Your changes are on this device.",
  still: "This page can only be read here. This device can’t write to its drive.",
  device_unread: "Couldn’t read what this device keeps of this page. More of it may come back.",
  device_failed: "Couldn’t save on this device. Keep this page open.",
  failed: "Couldn’t save this page. Your changes are on this device.",
};

const HERE = "Your changes are on this device.";

/**
 * The words of a notice. That this device has the changes is said only when it has them (`kept`), and of
 * a deleted page only to whoever may have written in it (`wrote`).
 */
export function noticeSentence(notice: PageNotice, kept: boolean, wrote = true): string | null {
  const words = NOTICE_SENTENCE[notice];
  if (notice === "deleted" && !wrote) return "This page was deleted.";
  return kept ? words : (words?.replace(HERE, "Keep this page open.") ?? null);
}

/** What the lamp in the header says; `null` for nothing beside a notice that says it. */
export function lampWords(state: PageSessionState): string | null {
  if (state.notice === "syncing") return "Syncing…";
  switch (state.save) {
    case "saving":
    case "unsaved":
      return "Saving…";
    case "offline":
      return state.waits === true ? "Saved on this device" : "Offline · Saved on this device";
    case "read_only":
      return "Read only";
    case "saved":
      if (state.late === true) return "Saved · others’ changes come a little later";
      return state.live ? "Saved" : "Only you are editing";
    case "full":
    case "failed":
      return null;
  }
}

/** Why a page did not open, for the person. */
export const OPEN_SENTENCE = {
  not_here: "This note isn’t on this device yet.",
  /** There may be all of the page, or nothing: nobody can say that it is not here. */
  unread: "keeper could not read what this device keeps of this page. Try again.",
  not_held: "This device holds no such drive.",
  gone: "This page is no longer on its drive.",
  forbidden: "You may not open this page.",
  too_large: "This page is too large to open here.",
  not_text: "This file is not a page.",
  failed: "keeper could not open this page.",
} as const;

export type OpenFailureKind = keyof typeof OPEN_SENTENCE;

export class PageOpenFailure extends Error {
  readonly kind: OpenFailureKind;
  constructor(kind: OpenFailureKind) {
    super(OPEN_SENTENCE[kind]);
    this.name = "PageOpenFailure";
    this.kind = kind;
  }
}
