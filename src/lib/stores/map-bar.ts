/** Where a tablet's bar over the river map takes what the map's corner has to give; `null` while there is no such bar. */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";

export const mapBarStore = createStore<{ readonly slot: HTMLElement | null }>()(() => ({
  slot: null,
}));

export const setMapBarSlot = (slot: HTMLElement | null) => mapBarStore.setState({ slot });

export const useMapBarSlot = () => useStore(mapBarStore, (state) => state.slot);
