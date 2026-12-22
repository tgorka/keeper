/**
 * The drafts other programs left, as this window holds them (D-52): a mirror of `messages.drafts`,
 * apart from the person's own unsent text (`drafts.ts`), which no draft here ever changes.
 *
 * Not built yet: the drafts' story (Companion E05 S5) fills it here.
 */
import { createStore } from "zustand/vanilla";
import type { MessagesDraftVm } from "@/lib/ipc/gen/MessagesDraftVm";

export interface ProposedDraftsState {
  /** Oldest first; `null` until they were read. */
  drafts: readonly MessagesDraftVm[] | null;
}

export const proposedDraftsStore = createStore<ProposedDraftsState>()(() => ({ drafts: null }));
