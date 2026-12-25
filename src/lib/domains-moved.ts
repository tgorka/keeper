/**
 * This device's domains changed: one was bound a moment after start, paired, or let go. The shell tells it with
 * `shell_registry_follow`; the registry itself need not have changed, and a window that has none may listen here.
 */
const listeners = new Set<() => void>();

export function domainsMoved(): void {
  for (const listener of [...listeners]) listener();
}

export function onDomainsMoved(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}
