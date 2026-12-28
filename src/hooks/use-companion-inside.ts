/**
 * keeper's main window says that the companion's client can stand in it, and hears the view the shell
 * lays there (AA/AD-7). Shift+F11 gives the companion the whole window and takes the person back to where
 * they were; inside its client the shell hears that key, and the keyboard then stays in the client.
 * Where the shell cannot make the view, nothing is asked of it; the keys that are down are followed all the
 * same, for the focus that goes back to a control of keeper's waits for them everywhere.
 *
 * It also follows the companion for as long as it stands: its list, who needs the person, whether it is switched on. The menu's entry
 * did, and a window without the menu would know none of it.
 */
import { useEffect } from "react";
import { useMedia } from "@/hooks/use-media";
import { underDialog } from "@/lib/chord";
import { useCapabilitiesStore } from "@/lib/stores/capabilities";
import { lookAtCompanion, useCompanion, watchCompanion } from "@/lib/stores/companion";
import {
  canBeMade,
  followCompanionInside,
  followKeys,
  NARROW,
  toggleCompanion,
  useCompanionInside,
  useOpensHere,
} from "@/lib/stores/companion-inside";

function useFollowed(): void {
  const here = useOpensHere();
  const on = useCompanion((s) => s.on);
  const told = useCompanion((s) => s.told);
  // biome-ignore lint/correctness/useExhaustiveDependencies: `told` is the ask to look again.
  useEffect(() => {
    if (here) void lookAtCompanion();
  }, [here, told]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: as above.
  useEffect(() => (here && on === true ? watchCompanion() : undefined), [here, on, told]);
}

export function useCompanionInsideHere(): void {
  const made = useCapabilitiesStore((s) => canBeMade(s.capabilities));
  useFollowed();
  useEffect(followKeys, []);
  useEffect(() => {
    if (!made) return;
    const unfollow = followCompanionInside();
    const both = (event: KeyboardEvent) => {
      const { key, shiftKey, altKey, ctrlKey, metaKey, repeat, isComposing } = event;
      if (
        key !== "F11" ||
        !shiftKey ||
        altKey ||
        ctrlKey ||
        metaKey ||
        isComposing ||
        underDialog()
      )
        return;
      event.preventDefault();
      if (!repeat) toggleCompanion();
    };
    window.addEventListener("keydown", both);
    return () => {
      window.removeEventListener("keydown", both);
      unfollow();
    };
  }, [made]);
}

/** Whether the list of conversations is away, and whether that is for want of room. */
export function useListFolded(): { folded: boolean; narrow: boolean } {
  const narrow = useMedia(NARROW);
  const kept = useCompanionInside((s) => s.folded);
  const peek = useCompanionInside((s) => s.peek);
  return { folded: narrow ? !peek : kept, narrow };
}
