/**
 * The ways to the side menu and back, and their words (all-in-river E04-REQ-04): the chord, the entry in Options of the map, the row of
 * the cheat sheet. The palette's commands are Rust's, and there is none for it.
 */
import { toast } from "sonner";
import { linuxChords } from "@/lib/chord";
import type { MenuSectionVm } from "@/lib/ipc/client";
import { showSideMenu, sideMenuStore } from "@/lib/stores/side-menu";

/** Written as Rust writes the other shortcuts of this system (`platform/desktop.rs`). */
export const sideMenuChord = (): string => (linuxChords() ? "Alt+Shift+B" : "⌘⇧B");

/** Shows the menu or hides it, and says which. Where it stands whatever is chosen, that is said where everybody sees it. */
export function toggleSideMenu(): void {
  const { shown, forced } = sideMenuStore.getState();
  if (!forced) {
    showSideMenu(!shown, shown ? "The side menu is hidden." : "The side menu is shown.");
    return;
  }
  showSideMenu(!shown);
  toast(
    shown
      ? "The side menu is hidden on the River. It stays here, where nothing else leads out."
      : "The side menu is shown on the River too.",
    { id: "side-menu" },
  );
}

const ROW = "side-menu";
const WITH = "Navigation";

/** The shortcuts of the registry with this one, which is the window's own: Rust knows no menu that may be hidden. */
export function withSideMenu(sections: readonly MenuSectionVm[]): MenuSectionVm[] {
  const row = {
    id: ROW,
    title: "Show / Hide Side Menu",
    shortcut: sideMenuChord(),
    toggleGroup: null,
    requiresOpenChat: false,
  };
  if (!sections.some(({ category }) => category === WITH))
    return [{ category: WITH, items: [row] }, ...sections];
  return sections.map((section) =>
    section.category === WITH ? { ...section, items: [...section.items, row] } : section,
  );
}
