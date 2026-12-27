/** The shelf's words (DESIGN-keeperbook §6, §7, §9). */
import type { LampState } from "@/components/ui/lamp";
import { logFailure } from "@/lib/failure";
import { type ShelfError, ShelfFailure } from "@/lib/keeperbook/shelf";
import type { PageSaveState } from "@/lib/keeperbook/types";

export { titleMatches } from "@/lib/notes/one/search";

export const NO_PAGES = "No pages yet. Choose New page to start writing.";
export const NO_NOTES_FOUND = "No notes found.";
export const NO_DRIVE = "Choose a drive to start writing.";
/** No drive can come before this device knows the server they lie on. */
export const NO_SERVER =
  "No server is set on this device. Your drives come from your agents server: enter its address to start writing.";
export const SET_SERVER = "Set the server";
export const NOTE_NOT_HERE = "This note isn’t on this device yet.";
export const PAGE_NOT_HERE = "Not on this device yet";
export const NAME_MISSING = "Enter a name.";
export const NAME_TAKEN = "This name is already in use.";
export const NAME_REFUSED = "This name can’t be used.";
export const SHELF_OFFLINE = "Offline · Showing what is on this device";
/** Before anything of the drive was read, whether its server is silent or the reading goes on. */
export const SHELF_NOT_HERE = "This drive isn’t on this device yet.";
export const SHELF_UNREAD = "Couldn’t read this drive.";
export const SHELF_IDENTITY_FAILED = "Couldn’t check your account.";
/** Below a page that keeper kept because two versions of it clashed. */
export const CONFLICT_COPY = "Second version. This page was changed in two places at once.";
/** Pre-upgrade unsent pages whose writer could not be tied to an HQ actor. */
export const LEGACY_UNATTRIBUTED =
  "Unsent changes from an earlier version of keeper are kept on this device. They were written before changes were tied to your account, so keeper does not know whose they are.";
export const LEGACY_PRE_PAIRING =
  "Unsent changes from an earlier version of keeper are kept on this device. Choose whether to bring them into your current pairing or discard them.";

export const trashQuestion = (title: string) => `Move “${title}” to the trash?`;
export const trashDetail = (drive: string) =>
  `The page leaves the drive “${drive}” on every device that holds it.`;

const REFUSALS: Readonly<Partial<Record<ShelfError, string>>> = {
  name_taken: NAME_TAKEN,
  name_invalid: NAME_REFUSED,
  no_drive: NO_DRIVE,
};

/** What a person reads when an act of the shelf failed; what the shelf did not word itself goes to the log. */
export function refusal(source: string, fallback: string, error: unknown): string {
  if (!(error instanceof ShelfFailure)) {
    logFailure(source)(error);
    return fallback;
  }
  if (error.reason === "offline") {
    return `${fallback} This device is offline.`;
  }
  return REFUSALS[error.reason] ?? `${fallback} ${error.message}`.trim();
}

/** What a tile says of a page's state; nothing for one that is as it should be. */
export const PAGE_STATES: Readonly<
  Partial<Record<PageSaveState, { readonly lamp: LampState; readonly words: string }>>
> = {
  saving: { lamp: "working", words: "Saving…" },
  unsaved: { lamp: "working", words: "Syncing…" },
  offline: { lamp: "idle", words: "Saved on this device" },
  failed: { lamp: "fault", words: "Couldn’t save on this device." },
};
/** The same of a page the drive does not have while its server does not answer. */
export const PAGE_OFFLINE = { lamp: "idle", words: "Offline · Saved on this device" } as const;
