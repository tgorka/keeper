/**
 * What the person does with a conversation from the sidebar, and what is said of it there: in the
 * sidebar's own line, never over the companion's client. No act answers an agent's request; that is
 * done in the conversation alone.
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import { DID, takeBack, UNDO_MS } from "@/lib/companion-rows";
import { logFailure } from "@/lib/failure";
import type { CompanionTarget } from "@/lib/ipc/companion-inside";
import type { OrganizeChange } from "@/lib/ipc/gen/OrganizeChange";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import { organizeConversation } from "@/lib/stores/companion";
import {
  type CompanionOpening,
  companionInsideStore,
  donePicking,
  NOT_OPENED,
  openCompanion,
} from "@/lib/stores/companion-inside";
import { syncErrorMessage } from "@/lib/stores/sync";
import { threadTitle } from "./list-state";

export interface Notice {
  text: string;
  /** Something was refused; else it was done. */
  refused: boolean;
  undo?: () => void;
}

const store = createStore<{ notice: Notice | null }>()(() => ({ notice: null }));
export const useNotice = (): Notice | null => useStore(store, (s) => s.notice);

let timer: ReturnType<typeof setTimeout> | undefined;

/** What was done is said for a while; what was refused, until something else is. */
export function notice(next: Notice | null): void {
  clearTimeout(timer);
  store.setState({ notice: next });
  if (next !== null && !next.refused) timer = setTimeout(() => notice(null), UNDO_MS);
}

const refused = (text: string) => notice({ text, refused: true });

/** Do `work`; a sentence it answers, or the one it throws, is why it was not done. */
export async function attempt(
  source: string,
  work: () => Promise<string | null>,
  fallback: string,
): Promise<boolean> {
  try {
    const why = await work();
    if (why !== null) refused(why);
    return why === null;
  } catch (raw: unknown) {
    logFailure(source)(raw);
    refused(syncErrorMessage(raw, fallback));
    return false;
  }
}

/** Open a conversation. While the slot is keeper's own, it says itself why nothing came. */
export function open(target: CompanionTarget, opening: CompanionOpening = {}): void {
  notice(null);
  donePicking();
  openCompanion(target, opening).then(
    (opened) => {
      if (!opened) saidHere(NOT_OPENED);
    },
    (raw: unknown) => saidHere(syncErrorMessage(raw, NOT_OPENED)),
  );
}

function saidHere(why: string): void {
  const { vm, window } = companionInsideStore.getState();
  if (window || (vm.state === "ready" && vm.place === "inside")) refused(why);
}

const NOT_DONE = "That was not done.";

export async function organize(
  row: ThreadRowVm,
  change: OrganizeChange,
  until?: number,
): Promise<boolean> {
  const done = await attempt(
    "companion.sidebar.organize",
    () => organizeConversation(row.id, change, until),
    NOT_DONE,
  );
  const did = DID[change];
  if (!done) return false;
  notice(
    did === undefined
      ? null
      : {
          text: `${did} “${threadTitle(row)}”.`,
          refused: false,
          undo: () => {
            notice(null);
            void attempt(
              "companion.sidebar.undo",
              () => takeBack(row, change),
              "That could not be taken back.",
            );
          },
        },
  );
  return true;
}
