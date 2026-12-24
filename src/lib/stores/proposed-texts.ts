/**
 * The folder whose proposed texts somebody was led to (D-85): Settings opens that one as it shows
 * them (`components/settings/proposed-texts.tsx`). Pure UI state, and small: the river map leads there.
 */
import { createStore } from "zustand/vanilla";
import { settingsUiStore } from "./settings-ui";

export const askedTextsStore = createStore<{ folder: string | null }>(() => ({ folder: null }));

/** The name of a folder there, which takes the focus of whoever is led to it. */
export const textsHeadingId = (folder: string): string => `proposed-texts-${folder}`;

/** Have Settings land on the texts of `folder` the next time it is shown. */
export function askForTexts(folder: string): void {
  askedTextsStore.setState({ folder });
  settingsUiStore.getState().revealSection("local-api", textsHeadingId(folder));
}
