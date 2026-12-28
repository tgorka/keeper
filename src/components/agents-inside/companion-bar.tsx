/**
 * keeper's own bar over the companion's client (design.md, states 2, 3 and 6): the list of conversations
 * at its left, and always in the same corner at its right the way back to where the person came from. The
 * client's rectangle begins under it. Over the River the one thing that needs the person and `Places` stand
 * before that way, as in the bar of any view in full screen (all-in-river E04-REQ-01, E04-REQ-02).
 */
import { PanelLeftClose, PanelLeftOpen } from "lucide-react";
import { type Ref, useContext } from "react";
import { BarEnd } from "@/lib/room/ground";
import { detachCompanion } from "@/lib/stores/companion-inside";
import { cn } from "@/lib/utils";
import { BAR_BUTTON, CompanionWays, NOT_DETACHED } from "./companion-ways";
import { attempt } from "./sidebar/acts";

export const detach = () =>
  void attempt(
    "companion.detach",
    async () => ((await detachCompanion()) ? null : NOT_DETACHED),
    NOT_DETACHED,
  );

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
  const Glyph = folded ? PanelLeftOpen : PanelLeftClose;
  const end = useContext(BarEnd);
  return (
    <header
      data-slot="companion-bar"
      className="companion-bar relative isolate flex h-10 shrink-0 items-center gap-2 overflow-hidden border-b pr-2 pl-3"
    >
      {folded && <div aria-hidden="true" className="companion-bar-art river-bridge" />}
      <button
        ref={toggle}
        type="button"
        aria-expanded={!folded}
        aria-keyshortcuts="Alt+B"
        title={`${folded ? "Show" : "Fold"} the conversations (Alt B)`}
        data-slot="companion-conversations"
        data-view-home=""
        className={cn(BAR_BUTTON, "-ml-1 border-transparent")}
        onClick={onToggle}
      >
        <Glyph aria-hidden="true" />
        {picking ? "Back to conversation" : "Conversations"}
      </button>
      {folded && (
        <>
          <span aria-hidden="true" className="h-4 w-px bg-current opacity-25" />
          <h2 className="shrink-0 pl-1 font-heading text-title">Companion</h2>
        </>
      )}
      <div className="min-w-0 flex-1" />
      {end !== null && <div className="companion-end">{end}</div>}
      <CompanionWays full onDetach={detach} detachKey="Alt O" />
    </header>
  );
}
