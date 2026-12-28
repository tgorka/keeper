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
import { type Keeping, keeping } from "@/lib/keeping";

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

/** `undefined`: nothing is known of it, and it passes for one that is not muted. */
const setMuted = (name: string, muted: boolean | undefined): void =>
  networksStore.setState(({ muted: { [name]: _, ...others } }) => ({
    muted: muted === undefined ? others : { ...others, [name]: muted },
  }));
const mutes = new Map<string, Keeping<boolean>>();
const muteOf = (name: string): Keeping<boolean> => {
  const known = mutes.get(name);
  if (known !== undefined) return known;
  const mute = keeping<boolean>({
    get: () => networkMuteGet(name),
    set: (muted) => networkMuteSet(name, muted),
    show: (muted) => setMuted(name, muted),
    unread: (raw) => {
      logFailure("networks.muteGet")(raw);
      setMuted(name, undefined);
    },
  });
  mutes.set(name, mute);
  return mute;
};

/** Read whether `name` is muted. One state for every row of it: the menu's and the one in the filter of Chats. */
export const readNetworkMute = (name: string): Promise<void> => muteOf(name).read();

/** Mute `name`, or no longer: shown at once, and read again where it was not kept. */
export async function toggleNetworkMute(name: string): Promise<void> {
  const muted = !(networksStore.getState().muted[name] ?? false);
  const kept = muteOf(name).write(muted);
  setMuted(name, muted);
  await kept.catch(logFailure("networks.muteSet"));
}

/**
 * React selector hook over {@link networksStore}. Pass a selector to subscribe to
 * just the slice a component needs.
 */
export function useNetworksStore<T>(selector: (state: NetworksState) => T): T {
  return useStore(networksStore, selector);
}
