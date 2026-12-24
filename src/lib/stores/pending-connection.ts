/**
 * Hand-off for a Google address a person chose to follow when their drive had no Google connection
 * yet (Story 4.2, C4-REQ-07): Settings › Connections opens a new Google connection form for that
 * drive with the item prefilled and the original address kept. Pure UI state; domain state stays
 * in Rust.
 */
import { createStore } from "zustand/vanilla";
import { goToView, viewIsThere } from "@/lib/go-to-view";
import type { GoogleAddressKind } from "@/lib/sources/google-address";
import { settingsUiStore } from "./settings-ui";

export interface PendingConnectionDraft {
  readonly domain: string;
  readonly provider: "google";
  /** `file:<id>` or `folder:<id>` */
  readonly include: string;
  /** The original Google address the person dropped, pasted, or entered. */
  readonly address: string;
  readonly googleKind: GoogleAddressKind;
}

export const pendingConnectionStore = createStore<{ draft: PendingConnectionDraft | null }>(() => ({
  draft: null,
}));

/** Lead the person to Settings › Connections to create a Google connection with `draft` kept. */
export function leadToNewGoogleConnection(draft: PendingConnectionDraft): boolean {
  if (!viewIsThere("settings")) return false;
  pendingConnectionStore.setState({ draft });
  settingsUiStore.getState().revealSection("connections");
  goToView("settings");
  return true;
}

export function clearPendingConnection(): void {
  pendingConnectionStore.setState({ draft: null });
}
