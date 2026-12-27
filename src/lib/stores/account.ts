/**
 * The optional account's mirror (Epic 82, AD-308…AD-316).
 *
 * A vanilla zustand store created at module load, holding exactly what Rust
 * last pushed over `account_subscribe` (or answered from a command) — never a
 * source of truth, never a token. Every sentence a surface shows about the
 * account is `vm.sentence`, composed in Rust.
 *
 * Snapshots arrive by two roads — the subscription's pushes and each
 * command's own answer — and nothing orders one against the other: Settings
 * opened mid-sign-in can receive `account_state`'s `signingIn` after the
 * subscription has already pushed `syncing`. Rust stamps every snapshot with
 * a per-process `revision` that only grows, so the store keeps the newest and
 * drops an older one whichever road it came by.
 *
 * It also holds the two pieces of state that are the webview's own: which
 * setup link the confirmation sheet is open on, and whether the keeper-account
 * entry dialog (Add account › keeper account…) is up. Settings, the first-run
 * wizard, that dialog and a `keeper://setup` deep link all open the SAME sheet
 * through {@link AccountState.openSetup}, so there is one sheet and one set of
 * words for "check these hosts before you continue", whichever way somebody
 * arrived — and submitting a link closes the entry dialog, so only one of the
 * two surfaces is ever up.
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import type { OrgAccountVm } from "@/lib/ipc/client";

/**
 * What the store holds before Rust has answered, and what an install with no
 * account answers: not configured, nothing else. Surfaces read it as "no
 * account", which is the one state that must look exactly like keeper did
 * before accounts existed.
 */
export const NO_ACCOUNT: OrgAccountVm = {
  configured: false,
  id: null,
  name: null,
  issuerHost: null,
  repoHost: null,
  repoMode: null,
  state: "none",
  sentence: null,
  problem: false,
  attempt: null,
  identity: null,
  device: null,
  devices: [],
  lastSyncedMs: null,
  faults: [],
  offers: { providers: [], matrix: [] },
  restore: { sentence: null, pending: [], listeningOff: false },
  revision: 0,
};

export interface AccountState {
  /** The account exactly as Rust last described it. */
  vm: OrgAccountVm;
  /** Whether the account subscription mirror is waiting, authoritative, or failed. */
  mirrorStatus: "pending" | "ready" | "failed";
  /** True after a subscription failure or explicit retry until `setSubscribedVm` establishes a live stream. */
  awaitingSubscription: boolean;
  /** Bumped by `retryMirror()` so mirror hooks re-open a failed subscription. */
  mirrorRetryNonce: number;
  /** The link the setup sheet is open on, or `null` while it is closed. */
  setupLink: string | null;
  /** Whether the keeper-account entry dialog is open. */
  entryOpen: boolean;
  /** Record a snapshot from a command's answer, unless a newer one is held (does not clear a failed subscription). */
  setVm: (vm: OrgAccountVm) => void;
  /** Record a snapshot delivered over `account_subscribe` and mark the subscription ready. */
  setSubscribedVm: (vm: OrgAccountVm) => void;
  /** Record that `account_subscribe` failed so surfaces can expose retry even if a one-shot command answered. */
  markMirrorFailed: () => void;
  /** Ask mirror hooks to tear down and retry a failed or unsettled subscription. */
  retryMirror: () => void;
  /**
   * Open the confirmation sheet on a pasted, scanned or deep-linked setup
   * link. The entry dialog hands over to the sheet: it closes.
   */
  openSetup: (link: string) => void;
  /** Close the confirmation sheet. */
  closeSetup: () => void;
  /** Open the keeper-account entry dialog. */
  openEntry: () => void;
  /** Close the keeper-account entry dialog. */
  closeEntry: () => void;
}

export const accountStore = createStore<AccountState>()((set) => ({
  vm: NO_ACCOUNT,
  mirrorStatus: "pending",
  awaitingSubscription: false,
  mirrorRetryNonce: 0,
  setupLink: null,
  entryOpen: false,
  setVm: (vm) =>
    set((state) =>
      vm.revision < state.vm.revision
        ? state
        : {
            vm,
            mirrorStatus:
              state.mirrorStatus === "failed" || state.awaitingSubscription
                ? state.mirrorStatus
                : vm.revision > 0
                  ? "ready"
                  : state.mirrorStatus,
          },
    ),
  setSubscribedVm: (vm) =>
    set((state) => ({
      vm: vm.revision < state.vm.revision ? state.vm : vm,
      mirrorStatus: vm.revision > 0 ? "ready" : state.mirrorStatus,
      awaitingSubscription: vm.revision > 0 ? false : state.awaitingSubscription,
    })),
  markMirrorFailed: () => set({ mirrorStatus: "failed", awaitingSubscription: true }),
  retryMirror: () =>
    set((state) =>
      state.vm.revision > 0 && state.mirrorStatus !== "failed" && !state.awaitingSubscription
        ? state
        : {
            mirrorStatus: "pending",
            awaitingSubscription: true,
            mirrorRetryNonce: state.mirrorRetryNonce + 1,
          },
    ),
  openSetup: (link) => set({ setupLink: link, entryOpen: false }),
  closeSetup: () => set({ setupLink: null }),
  openEntry: () => set({ entryOpen: true }),
  closeEntry: () => set({ entryOpen: false }),
}));

/** React selector hook over {@link accountStore}. */
export function useAccountStore<T>(selector: (state: AccountState) => T): T {
  return useStore(accountStore, selector);
}

/**
 * Whether the account can stand in as a credential right now (AD-315): it is
 * signed in and nothing is refusing it. `syncing` counts — a repository fetch
 * in flight does not make the token any less good, and a choice that vanished
 * from a form for the seconds a sync takes would read as a bug. Offline,
 * sign-in-again and blocked do not: offering a credential that cannot be
 * obtained is offering a failure.
 */
export function accountUsable(vm: OrgAccountVm): boolean {
  return vm.identity !== null && (vm.state === "ready" || vm.state === "syncing");
}
