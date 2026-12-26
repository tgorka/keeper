/**
 * keeper's own bar over the companion's client (design.md, states 2, 3 and 6): the list of conversations
 * at its left, and always in the same corner at its right the way back to where the person came from. The
 * client's rectangle begins under it.
 */
import { Minimize2, PanelLeftClose, PanelLeftOpen, SquareArrowOutUpRight } from "lucide-react";
import type { Ref } from "react";
import { artSources } from "@/components/graph-journey/art";
import { VIEW_NAME } from "@/lib/go-to-view";
import {
  detachCompanion,
  shrinkCompanion,
  useCompanionInside,
} from "@/lib/stores/companion-inside";
import { type PrimaryView, RIVER_VIEW } from "@/lib/stores/primary-view";
import { cn } from "@/lib/utils";
import { attempt } from "./sidebar/acts";

const whereTo = (view: PrimaryView | null): string =>
  view === null || view === RIVER_VIEW || !(view in VIEW_NAME)
    ? "Shrink to map"
    : `Shrink to ${VIEW_NAME[view]}`;

const NOT_DETACHED = "The separate window did not open.";

export const detach = () =>
  void attempt(
    "companion.detach",
    async () => ((await detachCompanion()) ? null : NOT_DETACHED),
    NOT_DETACHED,
  );

const BRIDGE = artSources("bridge");
const BUTTON =
  "flex h-8 shrink-0 items-center gap-2 rounded-md border px-2.5 text-sm outline-none [&_svg]:size-4 [&_svg]:shrink-0";

export function CompanionBar({
  folded,
  picking,
  toggle,
  onToggle,
}: {
  folded: boolean;
  /** The list stands where the client does, in a window too narrow for both. */
  picking: boolean;
  toggle: Ref<HTMLButtonElement>;
  onToggle(): void;
}) {
  const cameFrom = useCompanionInside((s) => s.cameFrom);
  const apart = useCompanionInside((s) => s.vm.place === "window" && s.vm.state !== "none");
  const Glyph = folded ? PanelLeftOpen : PanelLeftClose;
  return (
    <header
      data-slot="companion-bar"
      className="companion-bar relative isolate flex h-10 shrink-0 items-center gap-2 overflow-hidden border-b pr-2 pl-3"
    >
      {folded && BRIDGE !== null && (
        <picture>
          <source type="image/avif" srcSet={BRIDGE.avif} sizes="1024px" />
          <img alt="" src={BRIDGE.fallback} className="companion-bar-art" />
        </picture>
      )}
      <button
        ref={toggle}
        type="button"
        aria-expanded={!folded}
        aria-keyshortcuts="Alt+B"
        title={`${folded ? "Show" : "Fold"} the conversations (Alt B)`}
        data-slot="companion-conversations"
        className={cn(BUTTON, "-ml-1 border-transparent")}
        onClick={onToggle}
      >
        <Glyph aria-hidden="true" />
        {picking ? "Back to conversation" : "Conversations"}
      </button>
      {folded && (
        <>
          <span aria-hidden="true" className="h-4 w-px bg-current opacity-25" />
          <h2 className="min-w-0 truncate pl-1 font-heading text-title">Companion</h2>
        </>
      )}
      <div className="min-w-0 flex-1" />
      <button
        type="button"
        aria-keyshortcuts="Shift+F11"
        data-slot="companion-shrink"
        className={cn(BUTTON, "font-semibold")}
        onClick={shrinkCompanion}
      >
        <Minimize2 aria-hidden="true" />
        {whereTo(cameFrom)}
        <kbd className="pl-0.5 font-mono font-normal text-meta">Shift+F11</kbd>
      </button>
      {!apart && (
        <button
          type="button"
          aria-label="Separate window"
          title="Separate window (Alt O)"
          aria-keyshortcuts="Alt+O"
          className={cn(BUTTON, "w-8 justify-center px-0")}
          onClick={detach}
        >
          <SquareArrowOutUpRight aria-hidden="true" />
        </button>
      )}
    </header>
  );
}
