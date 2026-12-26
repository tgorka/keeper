/**
 * The device's pinned companion conversation (Story 2.3, CV/AD-5, C2-REQ-06..08):
 * mirrors `companion.pinned` from Rust so Settings, the main-window button,
 * the map's stone and rows, and `/nixi <text>` agree on one pinned target.
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import { logFailure } from "@/lib/failure";
import {
  companionOpenPinned,
  companionPinnedClear,
  companionPinnedGet,
  companionPinnedLinkSet,
  companionPinnedSet,
  type PinnedConversationVm,
} from "@/lib/ipc/client";
import {
  type CompanionOpening,
  choosePlace,
  companionWhere,
  openCompanion,
} from "@/lib/stores/companion-inside";
import { syncErrorMessage } from "@/lib/stores/sync";

export interface PinnedCompanionState {
  pinned: PinnedConversationVm | null;
  hydrated: boolean;
}

export const pinnedCompanionStore = createStore<PinnedCompanionState>()(() => ({
  pinned: null,
  hydrated: false,
}));

export function usePinnedCompanion<T>(select: (state: PinnedCompanionState) => T): T {
  return useStore(pinnedCompanionStore, select);
}

let inflight: Promise<PinnedConversationVm | null> | null = null;

/** Read `companion.pinned` from Rust once (deduplicated while in flight). */
export function hydratePinnedCompanion(): Promise<PinnedConversationVm | null> {
  if (inflight === null) {
    const run = companionPinnedGet()
      .then((pinned) => {
        pinnedCompanionStore.setState({ pinned, hydrated: true });
        return pinned;
      })
      .catch((raw: unknown) => {
        logFailure("companion.pinned.read")(raw);
        pinnedCompanionStore.setState({ hydrated: true });
        return pinnedCompanionStore.getState().pinned;
      })
      .finally(() => {
        if (inflight === run) inflight = null;
      });
    inflight = run;
  }
  return inflight;
}

/** Return the current pinned conversation, hydrating once if not yet read. */
export async function ensurePinnedCompanion(): Promise<PinnedConversationVm | null> {
  const state = pinnedCompanionStore.getState();
  if (state.hydrated) return state.pinned;
  return await hydratePinnedCompanion();
}

/** Pin a conversation from the map (or by explicit id). */
export async function pinConversation(input: {
  label: string;
  threadId: string;
  environmentId?: string | null;
}): Promise<PinnedConversationVm> {
  const saved = await companionPinnedSet(input);
  pinnedCompanionStore.setState({ pinned: saved, hydrated: true });
  return saved;
}

/** Pin a conversation by pasting a T3 thread link in Settings. */
export async function pinConversationLink(
  link: string,
  label?: string | null,
): Promise<PinnedConversationVm> {
  const saved = await companionPinnedLinkSet({ link, label });
  pinnedCompanionStore.setState({ pinned: saved, hydrated: true });
  return saved;
}

/** Remove the pinned conversation setting. */
export async function clearPinnedConversation(): Promise<void> {
  await companionPinnedClear();
  pinnedCompanionStore.setState({ pinned: null, hydrated: true });
}

const NOT_OPENED = "The companion window did not open.";

/** Here it is a conversation as any other; in the separate window Rust reads which one it is. */
async function openPinned(prompt: string | undefined, opening: CompanionOpening): Promise<boolean> {
  const where = opening.where ?? companionWhere();
  const pinned = where === "here" ? await ensurePinnedCompanion() : null;
  if (pinned === null) {
    const opened = await companionOpenPinned(prompt);
    if (opened && opening.where !== undefined) choosePlace(opening.where);
    return opened;
  }
  const { threadId, environmentId } = pinned;
  return await openCompanion(
    {
      threadId,
      ...(environmentId === null ? {} : { environmentId }),
      ...(prompt === undefined ? {} : { prompt }),
    },
    opening,
  );
}

/**
 * Open the pinned conversation, optionally with `prompt` filled in as a draft
 * and never sent. Returns `null` on success or an actionable refusal sentence.
 */
export async function openPinnedConversation(
  prompt?: string,
  opening: CompanionOpening = {},
): Promise<string | null> {
  try {
    const opened = await openPinned(prompt, opening);
    return opened ? null : NOT_OPENED;
  } catch (raw: unknown) {
    logFailure("companion.pinned.open")(raw);
    return syncErrorMessage(raw, NOT_OPENED);
  }
}

/** Test-only: reset to unhydrated empty state. */
export function resetPinnedCompanionForTest(
  pinned: PinnedConversationVm | null = null,
  hydrated = false,
): void {
  inflight = null;
  pinnedCompanionStore.setState({ pinned, hydrated });
}
