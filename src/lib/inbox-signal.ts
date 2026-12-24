/**
 * Lightweight in-memory signal so inbox drops, pastes, and pickers outside `InboxPlace`
 * trigger an immediate re-read of the affected drive's inbox.
 */
import type { DomainVm } from "@/lib/core/gen/operations";

type InboxChangedListener = (at?: Pick<DomainVm, "server" | "domain">) => void;
const listeners = new Set<InboxChangedListener>();

/** Tell any mounted inbox view to re-read right away (e.g., after a drop or paste). */
export function notifyInboxChanged(at?: Pick<DomainVm, "server" | "domain">): void {
  for (const listener of [...listeners]) listener(at);
}

/** Subscribe to immediate inbox-refresh signals from drops, pastes, or pickers. */
export function onInboxChanged(listener: InboxChangedListener): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}
