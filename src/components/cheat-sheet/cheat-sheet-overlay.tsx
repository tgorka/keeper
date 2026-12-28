/**
 * Cheat-sheet overlay (Story 9.3, epic 9 spine).
 *
 * The ⌘? discovery surface: a searchable, read-only reference listing every shortcut
 * grouped by category, generated from the same action registry the palette consumes
 * (`cheat_sheet_sections` → `registry_sections()` → `palette_actions()`). There is no
 * hand-maintained list here — each toggle pair arrives already collapsed to one
 * unambiguous row (e.g. "Archive / Unarchive Chat" · `E`). The overlay fetches the
 * sections fresh on open (no TS store holds the reference), so adding/removing a
 * registry action changes this surface automatically (UX-DR15). The one row beside them is the
 * side menu's (`side-menu.ts`), whose chord is this window's own and no action of the registry's.
 *
 * This is a *reference*, not a runner: selecting a row does not dispatch. The search
 * box uses cmdk's own `shouldFilter` — a plain presentation filter over the static
 * reference list, NOT the Rust-authoritative chat/action ranking (AD-20 forbids
 * re-ranking *results*; this is not a result set). Modal depth ≤ 1: it is a single
 * overlay that owns Esc via the dialog.
 */
import { useEffect, useState } from "react";
import {
  Command,
  CommandDialog,
  CommandEmpty,
  CommandGroup,
  CommandInput,
  CommandItem,
  CommandList,
} from "@/components/ui/command";
import { Kbd } from "@/components/ui/kbd";
import { useReturnFocus } from "@/hooks/use-return-focus";
import { offeredActions } from "@/lib/action-views";
import { logFailure } from "@/lib/failure";
import type { MenuSectionVm } from "@/lib/ipc/client";
import { cheatSheetSections } from "@/lib/ipc/client";
import { shownActionShortcut, useRiverFlagsOwnNumberChords } from "@/lib/room/river-state";
import { withSideMenu } from "@/lib/side-menu";
import { useCheatSheetStore } from "@/lib/stores/cheat-sheet";
import { useHiddenViews } from "@/lib/stores/home";

export function CheatSheetOverlay() {
  const isOpen = useCheatSheetStore((state) => state.isOpen);
  const close = useCheatSheetStore((state) => state.close);
  const { onCloseAutoFocus } = useReturnFocus(isOpen);
  const [reference, setSections] = useState<MenuSectionVm[]>([]);
  // Without the shortcuts of a view this device's home hides, nor a group left empty.
  const hidden = useHiddenViews();
  const flagsOwnChords = useRiverFlagsOwnNumberChords();
  const sections = reference
    .map((section) => ({ ...section, items: offeredActions(section.items, hidden) }))
    .filter((section) => section.items.length > 0);

  // Fetch the reference fresh each time the overlay opens — no store mirrors it, so
  // the surface always reflects the current registry (UX-DR15). A fetch failure
  // leaves the last-known (or empty) sections and shows the empty state honestly.
  useEffect(() => {
    if (!isOpen) {
      return;
    }
    let cancelled = false;
    void cheatSheetSections()
      .then((next) => {
        if (!cancelled) {
          setSections(withSideMenu(next));
        }
      })
      // Read-only reference; a transient failure just shows no rows.
      .catch(logFailure("cheatSheet.sections"));
    return () => {
      cancelled = true;
    };
  }, [isOpen]);

  const onOpenChange = (open: boolean) => {
    if (!open) {
      close();
    }
  };

  return (
    <CommandDialog
      open={isOpen}
      onOpenChange={onOpenChange}
      onCloseAutoFocus={onCloseAutoFocus}
      title="Keyboard Shortcuts"
      description="Every keeper shortcut, grouped by category."
      className="w-[560px] max-w-[560px]"
    >
      {/* cmdk's own substring filter over the static reference (presentation, not
          result ranking). Each toggle pair is already one row from the registry. */}
      <Command>
        <CommandInput placeholder="Search shortcuts…" />
        <CommandList>
          <CommandEmpty>No shortcuts found.</CommandEmpty>
          {sections.map((section) => (
            <CommandGroup key={section.category} heading={section.category}>
              {section.items.map((item) => {
                const shortcut = shownActionShortcut(item.id, item.shortcut, flagsOwnChords);
                return (
                  <CommandItem
                    key={item.id}
                    // A search value that also matches the category so a category-name
                    // query keeps the group's rows; selecting a row is a no-op (reference).
                    value={`${item.title} ${section.category} ${shortcut ?? ""}`}
                  >
                    <span className="truncate">{item.title}</span>
                    {shortcut !== null && <Kbd className="ml-auto">{shortcut}</Kbd>}
                  </CommandItem>
                );
              })}
            </CommandGroup>
          ))}
        </CommandList>
      </Command>
    </CommandDialog>
  );
}
