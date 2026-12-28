/**
 * The ways to the side menu and back, and their words (all-in-river E04-REQ-04): the chord, the entry in Options of the map, the row of
 * the cheat sheet. The palette's commands are Rust's, and there is none for it.
 */
import { toast } from "sonner";
import { linuxChords } from "@/lib/chord";
import type { MenuSectionVm } from "@/lib/ipc/client";
import { showSideMenu, sideMenuStore, toldOfSideMenu } from "@/lib/stores/side-menu";

/** Written as Rust writes the other shortcuts of this system (`platform/desktop.rs`). */
export const sideMenuChord = (): string => (linuxChords() ? "Alt+Shift+B" : "⌘⇧B");

const SHOWN = "The side menu is shown.";

/** How long the notice of the first time stands: two sentences and a decision. */
export const FIRST_TIME_MS = 15_000;

/** Apart from what the chord says: the one takes no place of the other. */
const FIRST_TIME = "side-menu-hidden";

/** The menu stands, by whatever way: the notice says something that is no longer so. */
export const hiddenMenuIsBack = (): void => void toast.dismiss(FIRST_TIME);

/** Once for each device, on the first start without the menu. It goes by itself, and asks nothing. */
export function tellOfHiddenMenu(): void {
  toldOfSideMenu();
  toast.message(
    `The side menu is hidden. Places has every view, and ${sideMenuKeys()} brings the menu back.`,
    {
      id: FIRST_TIME,
      duration: FIRST_TIME_MS,
      action: { label: "Show it", onClick: () => showSideMenu(true, SHOWN) },
    },
  );
}

/** The same as the River writes its own keys, apart: `Alt K`. */
export const sideMenuKeys = (): string => sideMenuChord().replace(/\+/g, " ");

/** What the window says under the sentence of a map that is long in coming. */
export const menuMeanwhile = (): string => `${sideMenuKeys()} shows the menu`;

/** Shows the menu or hides it, and says which. Where it stands whatever is chosen, that is said where everybody sees it. */
export function toggleSideMenu(): void {
  const { shown, forced } = sideMenuStore.getState();
  if (!forced) {
    showSideMenu(!shown, shown ? "The side menu is hidden." : SHOWN);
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
