/**
 * The companion's own entry in the menu, after Atlas (design.md, states 2 and 3; note 9): one press from
 * any view brings the conversation back as it was. It counts who needs the person, and while the
 * companion is on screen it shows the list of conversations, or in it those who need the person. Only
 * where the companion can stand in this window, and while it is switched on.
 */
import { Bot, ChevronRight } from "lucide-react";
import { useEffect, useRef } from "react";
import { FOLD_STRIP } from "@/components/layout/fold-strip";
import { Button } from "@/components/ui/button";
import { IconHint } from "@/components/ui/tooltip";
import { useListFolded } from "@/hooks/use-companion-inside";
import { isFresh } from "@/lib/conversation-key";
import { lookAtCompanion, useCompanion, watchCompanion } from "@/lib/stores/companion";
import {
  askForNeeds,
  COMPANION_VIEW,
  foldCompanion,
  showCompanion,
  useOpensHere,
} from "@/lib/stores/companion-inside";
import { usePrimaryView } from "@/lib/stores/primary-view";
import { cn } from "@/lib/utils";

/** The entry is on screen in every view, and what it counts is followed as long. */
function useFollowed(here: boolean): void {
  const on = useCompanion((s) => s.on);
  const told = useCompanion((s) => s.told);
  // biome-ignore lint/correctness/useExhaustiveDependencies: `told` is the ask to look again.
  useEffect(() => {
    if (here) void lookAtCompanion();
  }, [here, told]);
  // biome-ignore lint/correctness/useExhaustiveDependencies: as above.
  useEffect(() => (here && on === true ? watchCompanion() : undefined), [here, on, told]);
}

const MOST = 99;

export function CompanionEntry({ collapsed }: { collapsed: boolean }) {
  const here = useOpensHere();
  useFollowed(here);
  const on = useCompanion((s) => s.on);
  const connected = useCompanion((s) => s.status?.connected === true);
  const needs = useCompanion(
    (s) => s.active?.rows.filter((row) => row.state === "needs_you" && isFresh(row)).length ?? 0,
  );
  const current = usePrimaryView() === COMPANION_VIEW;
  const { folded, narrow } = useListFolded();
  // A low window scrolls the rail: the way back to the list is in sight there, too.
  const line = useRef<HTMLLIElement>(null);
  useEffect(() => {
    if (current) line.current?.scrollIntoView({ block: "nearest" });
  }, [current]);
  if (!here || on !== true) return null;

  const count = connected ? needs : 0;
  const name = [
    "Companion",
    count === 0 ? null : `${count.toLocaleString()} ${count === 1 ? "needs" : "need"} you`,
  ]
    .filter(Boolean)
    .join(", ");
  const hint = !current ? name : folded ? `${name}. Show the conversations` : `${name}. Show who`;
  const press = () => {
    if (!current) showCompanion();
    else if (folded) foldCompanion(false, narrow);
    else askForNeeds();
  };
  const badge = count > 0 && (
    <span
      aria-hidden="true"
      data-slot="companion-count"
      className={cn(
        "inline-flex h-4 min-w-4 items-center justify-center rounded-full bg-held px-1 font-medium font-mono text-held-foreground text-meta leading-none",
        collapsed ? "absolute -top-1 -right-1.5" : "ml-auto",
      )}
    >
      {count > MOST ? `${MOST}+` : count}
    </span>
  );
  return (
    <li ref={line}>
      <IconHint label={hint} side="right">
        <Button
          type="button"
          variant="ghost"
          size={collapsed ? FOLD_STRIP.controlSize : undefined}
          aria-label={name}
          aria-current={current ? "page" : undefined}
          aria-expanded={current ? !folded : undefined}
          data-slot="companion-entry"
          className={cn(
            "relative",
            !collapsed && "w-full justify-start gap-2",
            current && "bg-accent text-accent-foreground",
          )}
          onClick={press}
        >
          <Bot aria-hidden="true" />
          {!collapsed && "Companion"}
          {badge}
          {collapsed && current && folded && (
            <ChevronRight
              aria-hidden="true"
              strokeWidth={2.5}
              className="absolute top-1/2 -right-1 size-3 -translate-y-1/2"
            />
          )}
        </Button>
      </IconHint>
    </li>
  );
}
