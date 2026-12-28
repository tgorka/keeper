/**
 * Keep the shell registry mirror current while keeper runs (E02-REQ-48).
 *
 * The registry is read at boot, but a binding of keeper's modules to this device's domains — the
 * first, a moment after start, or a rebind when a domain is paired — can add views (the graph
 * module's River view). The shell tells the main page through `shell_registry_follow`; each tick
 * reads `shell_registry` again. Reads are single-flight with one trailing read, so a burst is at most
 * two reads and an older answer never lands after a newer one. When the view on screen left the
 * registry, the shell falls back to its default view (the Inbox). One that no registry lists did not
 * leave it: the conversation (`COMPANION_VIEW`) is the shell's own, and somebody may be writing there.
 */
import { domainsMoved } from "@/lib/domains-moved";
import { logFailure } from "@/lib/failure";
import { type ShellRegistryVm, shellRegistry, shellRegistryFollow } from "@/lib/ipc/client";
import { purgeDrafts } from "@/lib/kept-drafts";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { shellRegistryStore } from "@/lib/stores/shell-registry";

/** The view the shell falls back to when the one on screen is no longer in the registry. */
export const DEFAULT_VIEW = "inbox";

let reading = false;
let trailing = false;

/** Mirror `vm`, and leave a view that it had before and has no more for the default one; the first one leaves any it does not have. */
function apply(vm: ShellRegistryVm): void {
  const { registry: before, applyRegistry } = shellRegistryStore.getState();
  applyRegistry(vm);
  const { view, setView } = primaryViewStore.getState();
  const has = ({ views }: ShellRegistryVm) => views.some(({ id }) => id === view);
  if (!has(vm) && (before === null || has(before))) setView(DEFAULT_VIEW);
}

/**
 * Read `shell_registry` and mirror it. A read already in flight takes one more after it instead.
 * A failure before any registry arrived fails the shell's boot (as the one read used to); a later
 * failure keeps the registry in hand and is logged.
 */
export async function refreshShellRegistry(): Promise<void> {
  if (reading) {
    trailing = true;
    return;
  }
  reading = true;
  try {
    do {
      trailing = false;
      try {
        apply(await shellRegistry());
      } catch (raw: unknown) {
        logFailure("app.shellRegistry")(raw);
        if (shellRegistryStore.getState().registry === null) {
          shellRegistryStore.getState().failRegistry();
        }
      }
    } while (trailing);
  } finally {
    reading = false;
  }
}

/** Read the registry now, and again whenever the shell says it may have changed. */
export function followShellRegistry(): void {
  void refreshShellRegistry();
  shellRegistryFollow(() => {
    // It moves whenever this device's domains change.
    purgeDrafts();
    domainsMoved();
    void refreshShellRegistry();
  }).catch(logFailure("app.shellRegistryFollow"));
}

/** Test-only: forget a read in flight. */
export function resetShellRegistryFollowForTest(): void {
  reading = false;
  trailing = false;
}
