/**
 * The toast on top now, by sonner's id, as the one toaster of the window hears it. Sonner tells a listener
 * only of toasts that come after it: whoever begins to draw while one is up asks here.
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";

export const newestToastStore = createStore<{ id: string | number | null }>()(() => ({ id: null }));

export const useNewestToast = (): string | number | null => useStore(newestToastStore, (s) => s.id);
