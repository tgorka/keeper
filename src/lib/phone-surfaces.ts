/**
 * Which primary views the phone stack can show (Story 66.1, AD-197, AD-27).
 *
 * The desktop frame renders every {@link PrimaryView}; the phone stack renders
 * the chat-list windows at level 0 and a subset of the rest as full-screen
 * *surfaces* at level 1. This table is the one place that subset is written
 * down, and three readers agree through it:
 *
 * - `PhoneShell` derives its level-1 surface from `primaryViewStore.view`
 *   with {@link phoneSurfaceFor} and renders the pane the value names.
 * - `SidebarPane`, when it is the drawer on the phone tier, keeps only the
 *   rows {@link phoneRoutesView} accepts — so a row the phone cannot land
 *   is absent rather than a tap that does nothing (AD-27). The drawer is the
 *   desktop sidebar verbatim, so the capability splice happens first and this
 *   filter second: a row is on the phone only if the capability is on AND the
 *   stack has a surface for it.
 * - The registry test enumerates the drawer's rows through the real shell and
 *   fails on any that opens no level.
 *
 * Adding a surface (66.3 `files`, 66.4 `notes`) is therefore: one member in
 * {@link PhoneSurface}, one arm in {@link phoneSurfaceFor} naming its
 * capability, and one branch in `PhoneShell`'s surface switch rendering the
 * pane. The drawer row and the test follow on their own.
 */
import type { CapabilitiesVm } from "@/lib/ipc/client";
import { capabilitiesStore } from "@/lib/stores/capabilities";
import type { PrimaryView } from "@/lib/stores/primary-view";
import { presentViews, shellRegistryStore } from "@/lib/stores/shell-registry";

/** The full-screen level-1 surfaces the phone stack renders. */
export type PhoneSurface =
  | "settings"
  | "approval"
  | "bridges"
  | "sync"
  | "files"
  | "notes"
  | "sessions";

/**
 * The surface a view opens on the phone, or `null` where the phone has none
 * for it. Gated where the desktop is (`sync`, `files`, `notes`, `sessions`),
 * by the same fact: the view is present in the shell registry for these
 * capabilities — absent, never a dead level, where the build cannot do the
 * thing. Files rides `sync` exactly as the desktop's nav entry does (Story
 * 66.3, AD-200): where no folder can be synced there is nothing to browse.
 * Notes rides `notes`, which since Story 66.4 is `sync` on every tier — a vault
 * is a synced folder, and the phone has the folder now. Sessions rides
 * `sessions`, which on a phone is true only while a folder there has a
 * sessions zone (98.2, `sessions_capability_of`); the Tasks view has no phone
 * surface.
 */
export function phoneSurfaceFor(
  view: PrimaryView,
  capabilities: CapabilitiesVm,
): PhoneSurface | null {
  switch (view) {
    case "sync":
    case "files":
    case "notes":
    case "sessions":
      return present(view, capabilities) ? view : null;
    case "approval":
    case "bridges":
    case "settings":
      return view;
    default:
      return null;
  }
}

/** Whether `view` is a present view of the shell registry for `capabilities`. */
function present(view: PrimaryView, capabilities: CapabilitiesVm): boolean {
  return presentViews(shellRegistryStore.getState().registry, {
    ...capabilitiesStore.getState(),
    capabilities,
  }).some((entry) => entry.id === view);
}

/**
 * Whether `view` is one of the chat-list windows — Chats, Archive, Agents —
 * which share the chat-list pane and the conversation beside it rather than
 * replacing them with a surface of their own.
 */
export function isChatWindowView(view: PrimaryView): boolean {
  return view === "inbox" || view === "archive" || view === "agents";
}

/**
 * Whether a drawer row for `view` lands somewhere on the phone: the chat
 * windows are level 0 (the stack always shows one of them), everything else
 * needs a surface.
 */
export function phoneRoutesView(view: PrimaryView, capabilities: CapabilitiesVm): boolean {
  return isChatWindowView(view) || phoneSurfaceFor(view, capabilities) !== null;
}
