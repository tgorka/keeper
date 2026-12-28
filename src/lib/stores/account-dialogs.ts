/**
 * Which question about an account stands before the person, and about which account (all-in-river E04-REQ-03).
 *
 * The menu, Options of the map and whatever else may ask only say so here; `account-dialogs.tsx`, which the shell mounts once,
 * draws it. So a question does not go with the menu that asked it. It keeps the account's id and nothing else: accounts that come
 * or go meanwhile change neither the question nor for whom it is, and one whose own account goes, goes with it.
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import { accountsStore } from "@/lib/stores/accounts";

/** The setup code is of this device's keeper account, of which there is one. */
export type AccountQuestion =
  | { what: "sign-out" | "coverage"; accountId: string }
  | { what: "share" };

export interface AccountDialogsState {
  standing: AccountQuestion | null;
  /** One at a time: a press that comes while a question stands changes neither that nor whose it is. */
  ask(question: AccountQuestion): void;
  close(): void;
}

export const accountDialogsStore = createStore<AccountDialogsState>()((set) => ({
  standing: null,
  ask: (question) =>
    set((state) => (state.standing === null && isHere(question) ? { standing: question } : state)),
  close: () => set({ standing: null }),
}));

const isHere = (question: AccountQuestion): boolean =>
  question.what === "share" ||
  accountsStore.getState().accounts.some(({ accountId }) => accountId === question.accountId);

/**
 * For as long as the dialogs stand: a question goes with its account, so one that comes back later finds none about it, and all go
 * with the dialogs. Nothing follows the accounts by being loaded: a node's window and a phone load the acts too.
 */
export function followAccounts(): () => void {
  const stop = accountsStore.subscribe(() => {
    const { standing, close } = accountDialogsStore.getState();
    if (standing !== null && !isHere(standing)) close();
  });
  return () => {
    stop();
    accountDialogsStore.getState().close();
  };
}

export function useAccountQuestion(): AccountQuestion | null {
  return useStore(accountDialogsStore, (s) => s.standing);
}
