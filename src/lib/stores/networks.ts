/**
 * Networks mirror store (AD-9, AD-20, Story 4.6).
 *
 * A vanilla zustand store created at module load *outside* React. It holds the
 * distinct-Networks {@link NetworkVm} list streamed from the Rust
 * `keeper-core::inbox` merge's sixth (networks) channel, plus the single active
 * Network selection. The list is a pure mirror of the Rust-authoritative
 * {@link NetworksSnapshot} (a whole snapshot replaces it wholesale — no diff
 * protocol, since Networks are few and derived pre-filter).
 *
 * The `activeNetwork` selection is **ephemeral view state** (no persistence): it
 * identifies the selected Network by its `name` (cross-account), and the actual
 * inbox filtering happens in Rust (poked via {@link setNetworkFilter}). This store
 * only mirrors the selection so the sidebar can render the active row and the chat
 * list its dismissible chip; it never derives, sorts, or filters inbox membership.
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import { logFailure } from "@/lib/failure";
import {
  type NetworksSnapshot,
  type NetworkVm,
  networkMuteGet,
  networkMuteSet,
} from "@/lib/ipc/client";

export interface NetworksState {
  /** The distinct-Networks list, exactly as Rust streamed it (name-sorted). */
  networks: NetworkVm[];
  /** The active Network filter (its name), or `null` when the inbox is unfiltered. */
  activeNetwork: string | null;
  /** Which Networks are muted (Story 10.2), by name, as Rust keeps it; one that was not read is absent. */
  muted: Readonly<Record<string, boolean>>;
  /** Replace the Network list from a streamed whole snapshot. */
  applySnapshot: (snapshot: NetworksSnapshot) => void;
  /** Set (or clear) the active Network selection. Does NOT poke the Rust filter —
   *  the caller pairs this with {@link setNetworkFilter}. */
  setActiveNetwork: (name: string | null) => void;
  /** Reset to the empty state (on unsubscribe / full sign-out). */
  clear: () => void;
}

/**
 * The vanilla store instance. Created once at module load, shared across the app;
 * the source of truth for the Network list stays in Rust.
 */
export const networksStore = createStore<NetworksState>()((set) => ({
  networks: [],
  activeNetwork: null,
  muted: {},
  applySnapshot: (snapshot) => set({ networks: snapshot.networks }),
  setActiveNetwork: (name) => set({ activeNetwork: name }),
  clear: () => set({ networks: [], activeNetwork: null, muted: {} }),
}));

/** How often each Network's mute was turned: a slow read, or a slow write that failed, undoes no newer press. */
const turned = new Map<string, number>();
const turnsOf = (name: string): number => turned.get(name) ?? 0;
const setMuted = (name: string, muted: boolean): void =>
  networksStore.setState((state) => ({ muted: { ...state.muted, [name]: muted } }));

/** Read whether `name` is muted. One state for every row of it: the menu's and the one in the filter of Chats. */
export async function readNetworkMute(name: string): Promise<void> {
  const asked = turnsOf(name);
  try {
    const muted = await networkMuteGet(name);
    if (asked === turnsOf(name)) setMuted(name, muted);
  } catch (raw) {
    // Open to "not muted" where nothing is known of it.
    logFailure("networks.muteGet")(raw);
  }
}

/** Mute `name`, or no longer: shown at once, and taken back where it was not kept. */
export async function toggleNetworkMute(name: string): Promise<void> {
  const before = networksStore.getState().muted[name] ?? false;
  const mine = turnsOf(name) + 1;
  turned.set(name, mine);
  setMuted(name, !before);
  try {
    await networkMuteSet(name, !before);
  } catch (raw) {
    logFailure("networks.muteSet")(raw);
    if (mine === turnsOf(name)) setMuted(name, before);
  }
}

/**
 * React selector hook over {@link networksStore}. Pass a selector to subscribe to
 * just the slice a component needs.
 */
export function useNetworksStore<T>(selector: (state: NetworksState) => T): T {
  return useStore(networksStore, selector);
}
