/**
 * Hand-off for a Google address a person chose to follow when their drive had no Google connection
 * yet (Story 4.2, C4-REQ-07): Settings › Connections opens a new Google connection form for that
 * drive with the item prefilled and the original address kept. Pure UI state; domain state stays
 * in Rust.
 */
import { createStore } from "zustand/vanilla";
import { openSetting } from "@/lib/open-setting";
import type { GoogleAddressKind } from "@/lib/sources/google-address";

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
  return openSetting("connections", undefined, () => {
    pendingConnectionStore.setState({ draft });
  });
}

export function clearPendingConnection(): void {
  pendingConnectionStore.setState({ draft: null });
}
