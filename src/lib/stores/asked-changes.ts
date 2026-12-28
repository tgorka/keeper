/**
 * The changes a person was led to: from "2 changes wait for you" to the first of them that is still open, in Settings › Local socket.
 * Free of Settings' own code, as `proposed-texts.ts` is, for the map asks by it.
 */
import { createStore } from "zustand/vanilla";
import { settingsUiStore } from "./settings-ui";

/** Those that were open as they pressed; `null` once Settings has taken them up. */
export const askedChangesStore = createStore<{ ids: readonly string[] | null }>(() => ({
  ids: null,
}));

/** What takes the focus there: the first change that is open, or the words that say that none is. */
export const CHANGE_LED_TO = "wire-change-led-to";

/** Have Settings land on the first of `ids` that is open the next time it is shown. */
export function askForChanges(ids: readonly string[]): void {
  askedChangesStore.setState({ ids });
  settingsUiStore.getState().revealSection("local-api", CHANGE_LED_TO);
}
