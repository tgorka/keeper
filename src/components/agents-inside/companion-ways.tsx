/**
 * The two ways out of where the conversation stands, last in keeper's bar over the client in both of its
 * rooms: first between the stone and the whole window (Shift+F11, there and back), then the separate window.
 */
import { Maximize2, Minimize2, SquareArrowOutUpRight } from "lucide-react";
import { useEffect, useRef } from "react";
import { VIEW_NAME } from "@/lib/go-to-view";
import { useRiverState } from "@/lib/room/river-state";
import {
  type CompanionInsideStore,
  fillWindow,
  shrinkCompanion,
  shrinksTo,
  useCompanionInside,
} from "@/lib/stores/companion-inside";
import { RIVER_VIEW } from "@/lib/stores/primary-view";
import { cn } from "@/lib/utils";
import "./companion-bar.css";

export const NOT_DETACHED = "The separate window did not open.";

export const BAR_BUTTON =
  "flex h-8 shrink-0 items-center gap-2 rounded-md border px-2.5 text-sm outline-none [&_svg]:size-4 [&_svg]:shrink-0";

const whereTo = (state: CompanionInsideStore): string => {
  const to = shrinksTo(state);
  if (to === "stone") return "Shrink to stone";
  return to === RIVER_VIEW || !(to in VIEW_NAME) ? "Shrink to map" : `Shrink to ${VIEW_NAME[to]}`;
};

/** Pressed by hand on the stone, the button has the keyboard in the whole window too. The map does that itself. */
let filled = false;

export function CompanionWays({
  full,
  onDetach,
  detachKey,
}: {
  /** It stands in the whole window. */
  full: boolean;
  onDetach(): void;
  /** The key that does the same here, where one does. */
  detachKey?: string;
}) {
  // Asked again as the River goes, or comes: it leads there no more then.
  useRiverState();
  const words = useCompanionInside(whereTo);
  const apart = useCompanionInside((s) => s.vm.place === "window" && s.vm.state !== "none");
  const button = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (filled) button.current?.focus({ preventScroll: true });
    filled = false;
  }, []);
  const Glyph = full ? Minimize2 : Maximize2;
  return (
    <>
      <button
        ref={button}
        type="button"
        aria-keyshortcuts="Shift+F11"
        data-slot={full ? "companion-shrink" : "companion-fill"}
        className={cn(BAR_BUTTON, "min-w-36 justify-center font-semibold")}
        onClick={() => {
          filled = !full;
          if (full) shrinkCompanion();
          else fillWindow();
        }}
      >
        <Glyph aria-hidden="true" />
        {full ? words : "Full screen"}
        <kbd className="companion-key pl-0.5 font-mono font-normal text-meta">Shift+F11</kbd>
      </button>
      {!apart && (
        <button
          type="button"
          aria-label="Separate window"
          title={`Separate window${detachKey === undefined ? "" : ` (${detachKey})`}`}
          aria-keyshortcuts={detachKey?.replace(" ", "+")}
          className={cn(BAR_BUTTON, "w-8 justify-center px-0")}
          onClick={onDetach}
        >
          <SquareArrowOutUpRight aria-hidden="true" />
        </button>
      )}
    </>
  );
}
