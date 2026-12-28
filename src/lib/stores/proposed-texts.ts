/**
 * Proposed texts UI state shared between the River map and Settings (D-85; all-in-river E02-REQ-06).
 *
 * Kept tiny and strictly free of Settings UI or `src/lib/places/signals.ts` imports so
 * `river-view.tsx`, `river-stone-face.tsx`, and `open-setting.ts` can read waiting folder counts
 * and open inline folder review without adding weight to `journey lazy JS`.
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import type { ProposedFolderVm } from "@/lib/ipc/gen/ProposedFolderVm";
import { settingsUiStore } from "./settings-ui";

export const askedTextsStore = createStore<{ folder: string | null }>(() => ({ folder: null }));

/** The name of a folder in Settings › Local socket, which takes focus when led there. */
export const textsHeadingId = (folder: string): string => `proposed-texts-${folder}`;

/** Have Settings land on the texts of `folder` the next time it is shown. */
export function askForTexts(folder: string): void {
  askedTextsStore.setState({ folder });
  settingsUiStore.getState().revealSection("local-api", textsHeadingId(folder));
}

/** Exact `(server, domain, folder)` identity for inline proposed-texts review on a folder stone. */
export interface ProposedTextsTarget {
  readonly server: string;
  readonly domain: string;
  readonly folder: string;
  readonly title: string;
}

export interface ProposedTextsStoneState {
  /** Latest waiting folders snapshot pushed by `textsSignal` (`AFTER_MAP`). */
  folders: readonly ProposedFolderVm[];
  /** Folder currently open for inline proposed-texts review on its River stone, or `null`. */
  openFolder: ProposedTextsTarget | null;
  setFolders: (folders: readonly ProposedFolderVm[]) => void;
  openFolderTexts: (target: ProposedTextsTarget) => void;
  closeFolderTexts: () => void;
}

const INITIAL_STONE: Pick<ProposedTextsStoneState, "folders" | "openFolder"> = {
  folders: [],
  openFolder: null,
};

export const proposedTextsStoneStore = createStore<ProposedTextsStoneState>()((set) => ({
  ...INITIAL_STONE,
  setFolders: (folders) => set({ folders }),
  openFolderTexts: (target) => set({ openFolder: target }),
  closeFolderTexts: () =>
    set((state) => (state.openFolder === null ? state : { openFolder: null })),
}));

export function useProposedTextsStone<T>(selector: (state: ProposedTextsStoneState) => T): T {
  return useStore(proposedTextsStoneStore, selector);
}

export function openFolderTexts(target: ProposedTextsTarget): void {
  proposedTextsStoneStore.getState().openFolderTexts(target);
}

export function closeFolderTexts(): void {
  proposedTextsStoneStore.getState().closeFolderTexts();
}

let textsRefresher: (() => Promise<void>) | null = null;

/** Register the live `textsSignal` poll trigger so Approve/Refuse/Undo refreshes immediately. */
export function registerTextsRefresher(refresh: (() => Promise<void>) | null): void {
  textsRefresher = refresh;
}

/** Re-read waiting proposed-text folders right away (updating Notifications and folder stones). */
export async function refreshTexts(): Promise<void> {
  await textsRefresher?.();
}

/**
 * Filter `folders` to those matching any `(server, domain, id)` place on the active folder stone.
 * Never matches bare `id` alone, so `All drives` and multi-server setups never collide.
 */
export function matchingProposedFolders(
  places: readonly { server: string; domain: string; id: string }[],
  folders: readonly ProposedFolderVm[],
): ProposedFolderVm[] {
  if (places.length === 0 || folders.length === 0) return [];
  return folders.filter((folder) =>
    places.some(
      (place) =>
        place.server === folder.server && place.domain === folder.domain && place.id === folder.id,
    ),
  );
}

/** Concise label for the waiting proposed-texts bar on a folder stone. */
export function proposedTextsBarLabel(count: number, domain?: string): string {
  const base = `${count} ${count === 1 ? "text waits" : "texts wait"} for you`;
  return domain === undefined ? base : `${base} in ${domain}`;
}

export function resetProposedTextsStoneForTest(): void {
  textsRefresher = null;
  proposedTextsStoneStore.setState(INITIAL_STONE);
  askedTextsStore.setState({ folder: null });
}
