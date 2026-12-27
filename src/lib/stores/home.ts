/**
 * This device's home (`hidden-views.ts`), and leaving a view it hides.
 *
 * The Home view draws the home, and `hiddenViews` is what every reader of
 * `presentViews` leaves out. Hiding a view changes no permission (INV-2).
 *
 * Home itself is there only for a device in an organisation: until an answer
 * says so, and when the stream fails, it alone is hidden and keeper looks as it
 * did before there was a Home (INV-3).
 *
 * Whoever set the view — a shortcut, a notification — a hidden one is left
 * here, in one place, before anything draws it. What a person asks for goes
 * through `go-to-view.ts` first, which says so instead.
 */
import { leaveKeepingDrafts } from "@/lib/kept-drafts";
import { riverFailureStore } from "@/lib/room/river-state";
import { capabilitiesStore, isReducedCapabilityPlatform } from "@/lib/stores/capabilities";
import { opensHere } from "@/lib/stores/companion-inside";
import { hiddenViews, homeStore } from "@/lib/stores/hidden-views";
import {
  COMPANION_VIEW,
  type PrimaryView,
  primaryViewStore,
  RIVER_VIEW,
} from "@/lib/stores/primary-view";
import { presentViews, shellRegistryStore } from "@/lib/stores/shell-registry";

export * from "@/lib/stores/hidden-views";

/**
 * Leave a view that is not present, when it or the Inbox is hidden: for `from`,
 * the view the person was on, while that one is present; else for the River map
 * on desktops while it is present and healthy (closing the hidden room back to
 * the map, E01-REQ-08); else for the first present view. With neither hidden
 * this does nothing: a view a capability leaves out draws the chat windows, as
 * it always has. The companion is the shell's own and in no registry: it is
 * present while it can stand in this window.
 */
function leaveHiddenView(from?: PrimaryView): void {
  const hidden = hiddenViews();
  const { view } = primaryViewStore.getState();
  if (!hidden.includes(view) && !hidden.includes("inbox")) {
    return;
  }
  const capabilities = capabilitiesStore.getState();
  const present = presentViews(shellRegistryStore.getState().registry, capabilities, hidden).map(
    (entry) => entry.id as PrimaryView,
  );
  if (opensHere()) present.push(COMPANION_VIEW);
  if (present.length > 0 && !present.includes(view)) {
    if (from !== undefined && present.includes(from)) {
      primaryViewStore.setState({ view: from });
      return;
    }
    const riverFallback =
      !isReducedCapabilityPlatform(capabilities) &&
      !riverFailureStore.getState().failed &&
      present.includes(RIVER_VIEW);
    const target = riverFallback ? RIVER_VIEW : present[0];
    // Forced eviction (home/registry/capability update hid the active view): bypass
    // any async `holdViewDoor` and flush drafts synchronously so `primaryView` lands
    // on `RIVER_VIEW` (or `present[0]`) before React renders `AppShell` with an absent
    // `activeView` and tears down `<Ground>`.
    leaveKeepingDrafts(() => primaryViewStore.setState({ view: target }));
  }
}

homeStore.subscribe(() => leaveHiddenView());
primaryViewStore.subscribe((_, previous) => leaveHiddenView(previous.view));
shellRegistryStore.subscribe(() => leaveHiddenView());
capabilitiesStore.subscribe(() => leaveHiddenView());
