/**
 * keeper's Core API in the webview (KD/AD-2): {@link coreClient}, the document's one
 * {@link CoreClient} over the shell's commands, and the client's types.
 */
import { type CoreClient, createCoreClient } from "./client";
import { createTauriCoreTransport } from "./tauri-transport";

export {
  type CoreCallId,
  type CoreClient,
  type CoreDescriptionVm,
  type CoreError,
  type CoreFrame,
  type CoreInput,
  type CoreOperationId,
  type CoreOperations,
  type CoreOutput,
  type CoreStreamId,
  type CoreTransport,
  type CoreWatch,
  type CoreWatchHandlers,
  createCoreClient,
  isCoreError,
  OPENING_COMPLETE,
  openingCount,
} from "./client";
export { CATALOGUE_DIGEST } from "./gen/operations";
export { createTauriCoreTransport } from "./tauri-transport";

/** This page's id, minted once per document: the shell ends an older document's watches by it. */
function mintDocumentId(): string {
  const random = globalThis.crypto?.randomUUID?.();
  return random ?? `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
}

let client: CoreClient | null = null;

/** The document's one Core API client, over the shell. */
export function coreClient(): CoreClient {
  client ??= createCoreClient(createTauriCoreTransport(mintDocumentId()));
  return client;
}

/** Test-only: forget the document's client; the next {@link coreClient} is `next`, or a new one. */
export function resetCoreClientForTest(next?: CoreClient): void {
  client = next ?? null;
}
