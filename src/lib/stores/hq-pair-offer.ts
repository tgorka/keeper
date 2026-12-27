/**
 * Standalone pairing-offer dialog state (all-in-river E01-REQ-12).
 *
 * A scanned `keeper://agents/pair` QR code opens a modal confirmation dialog at the app root over
 * whatever screen is open — River map, failed River map, standing room, Settings, login screen, or
 * first-run wizard — without switching `primaryView` to Settings. Pure UI state: Rust holds the
 * pending offer in memory and publishes it over `hqStatusSubscribe`.
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";

export interface HqPairOfferState {
  /** Whether the pairing confirmation dialog is open. */
  open: boolean;
  /** The server address known when the offer opened, before `hqStatusSubscribe` pushes. */
  offer: string | null;
  /** Open the pairing confirmation dialog over whatever is on screen. */
  openOffer: (offer?: string | null) => void;
  /** Close the pairing confirmation dialog. */
  close: () => void;
}

/** Vanilla store shared between `useHqPairOffer`, `App` and `HqPairOfferDialog`. */
export const hqPairOfferStore = createStore<HqPairOfferState>()((set) => ({
  open: false,
  offer: null,
  openOffer: (offer) =>
    set((state) => ({
      open: true,
      offer: offer === undefined ? state.offer : offer,
    })),
  close: () => set({ open: false, offer: null }),
}));

/** React selector hook over {@link hqPairOfferStore}. */
export function useHqPairOfferStore<T>(selector: (state: HqPairOfferState) => T): T {
  return useStore(hqPairOfferStore, selector);
}
