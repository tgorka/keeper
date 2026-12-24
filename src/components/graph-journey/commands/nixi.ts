/**
 * Opening the pinned conversation from `/nixi <text>` in the river bar
 * (epic-commands C3-REQ-04, epic-threads Story 2.3, CV/AD-5, INV-2).
 *
 * When a pinned conversation is set, `draft` becomes a draft there (local or
 * linked environment via `environmentId`), never sent by itself. When nothing
 * is pinned, it opens a new conversation as before (still never sent).
 */

export type OpenCompanion = (options: {
  threadId?: string;
  environmentId?: string;
  prompt?: string;
}) => Promise<boolean>;

export interface PinnedCompanionTarget {
  label: string;
  threadId: string;
  environmentId: string | null;
}

export type ReadPinnedCompanion = () =>
  | PinnedCompanionTarget
  | null
  | Promise<PinnedCompanionTarget | null>;

/**
 * Open the pinned conversation (or a new conversation when none is pinned)
 * with `draft` filled in and never sent.
 * Returns `null` on success or a refusal sentence when it could not be opened.
 */
export async function openNixi(
  draft: string,
  open: OpenCompanion,
  readPinned?: ReadPinnedCompanion,
): Promise<string | null> {
  const trimmed = draft.trim();
  let pinned: PinnedCompanionTarget | null = null;
  if (readPinned !== undefined) {
    try {
      pinned = await readPinned();
    } catch {
      pinned = null;
    }
  }
  const target =
    pinned !== null
      ? {
          threadId: pinned.threadId,
          ...(pinned.environmentId !== null ? { environmentId: pinned.environmentId } : {}),
          ...(trimmed === "" ? {} : { prompt: trimmed }),
        }
      : trimmed === ""
        ? {}
        : { prompt: trimmed };
  const name = pinned?.label || "the conversation";
  try {
    const opened = await open(target);
    return opened ? null : `keeper could not open ${name} just now.`;
  } catch (raw: unknown) {
    if (
      typeof raw === "object" &&
      raw !== null &&
      "message" in raw &&
      typeof raw.message === "string" &&
      raw.message.trim() !== ""
    ) {
      return raw.message;
    }
    if (raw instanceof Error && raw.message.trim() !== "") return raw.message;
    return `keeper could not open ${name}.`;
  }
}
