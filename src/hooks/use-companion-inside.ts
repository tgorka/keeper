/**
 * keeper's main window says that the companion's client can stand in it, and hears the view the shell
 * lays there (AA/AD-7). Shift+F11 gives the companion the whole window and takes the person back to where
 * they were; inside its client the shell hears that key, and the keyboard then stays in the client.
 * Where the shell cannot make the view, nothing is asked of it; the keys that are down are followed all the
 * same, for the focus that goes back to a control of keeper's waits for them everywhere.
 */
import { useEffect } from "react";
import { useMedia } from "@/hooks/use-media";
import { underDialog } from "@/lib/chord";
import { useCapabilitiesStore } from "@/lib/stores/capabilities";
import {
  canBeMade,
  followCompanionInside,
  followKeys,
  NARROW,
  toggleCompanion,
  useCompanionInside,
} from "@/lib/stores/companion-inside";

export function useCompanionInsideHere(): void {
  const made = useCapabilitiesStore((s) => canBeMade(s.capabilities));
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
