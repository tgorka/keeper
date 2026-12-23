/**
 * What the person has not sent when the messages window leaves a chat or closes (E05-REQ-01).
 *
 * The composer saves its text itself: shortly after a keystroke, and what was typed since when it goes.
 * That is not enough with two windows on one chat. They keep its draft in one row, so a message sent in
 * the main window takes away the text that was saved from here, and here it still stands.
 */
import { logFailure } from "@/lib/failure";
import { loadDraft, saveDraft } from "@/lib/ipc/client";
import type { RoomRef } from "@/lib/people/contract";
import { attachmentsStore } from "@/lib/stores/attachments";
import { composerStore } from "@/lib/stores/composer";
import { draftsStore } from "@/lib/stores/drafts";

/**
 * The text that stands in `room`'s message field, or `null` when none does that this window has to
 * keep: text only read from the row is the row's, and text being put into a sent message is no draft.
 */
function standing({ accountId, roomId }: RoomRef): string | null {
  // In this window the composer alone marks a draft: from a keystroke until it is sent or emptied.
  const written = draftsStore.getState().keys.has(`${accountId} ${roomId}`);
  if (!written || composerStore.getState().pending?.mode === "edit") return null;
  // The room's own field: a thread's has none of the room's draft.
  const field = document.querySelector<HTMLTextAreaElement>(
    '[data-testid="composer-footer"] textarea',
  );
  return field?.value.trim() || null;
}

/**
 * Run `leave`, which takes `room`'s composer away, and then put what stood there back into the row if
 * the row holds nothing by now. Other text in it was written later, in the other window, and stays.
 * Resolves when the core has answered, so it has taken what the composer saved too.
 */
export async function leaveKeeping(room: RoomRef, leave: () => void): Promise<void> {
  const text = standing(room);
  leave();
  try {
    const kept = await loadDraft(room.accountId, room.roomId);
    if (text !== null && !kept) await saveDraft(room.accountId, room.roomId, text);
  } catch (raw: unknown) {
    logFailure("messages.keepUnsent")(raw);
  }
}

/** Whether files stand in the tray: attached and not sent, or being sent this moment. */
export function hasUnsentFiles(): boolean {
  return attachmentsStore.getState().pending.length > 0;
}
