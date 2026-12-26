/**
 * The other places a conversation on the map can open in (D-120, D-122), for a node's menu: T3 Code's own
 * client on the map's stone or in the whole of keeper's window, or in its separate one. None where there is
 * only the separate one.
 */
import { AppWindow, type LucideIcon, Maximize2, Waves } from "lucide-react";
import { toast } from "sonner";
import type { RiverMenuEntry } from "@/components/graph-journey/context-menu";
import { sayFailure } from "@/lib/failure";
import type { SavedConversationRef } from "@/lib/places/conversation-ref";
import {
  type CompanionWhere,
  companionWhere,
  NOT_OPENED,
  openCompanion,
  otherPlaces,
  PLACE_WORDS,
} from "@/lib/stores/companion-inside";

const ICON: Record<CompanionWhere, LucideIcon> = {
  stone: Waves,
  here: Maximize2,
  window: AppWindow,
};

/** All of them where the press itself opens keeper's own chat (`docked`), else those it does not take. */
export function companionElsewhere(
  { threadId, environmentId }: Pick<SavedConversationRef, "threadId" | "environmentId">,
  docked: boolean,
): RiverMenuEntry[] {
  const others = otherPlaces();
  if (others.length === 0) return [];
  return [...(docked ? [companionWhere()] : []), ...others].map((where) => {
    const Icon = ICON[where];
    return {
      kind: "item",
      id: `open-conversation-${where}`,
      label: PLACE_WORDS[where],
      icon: <Icon className="size-3.5" />,
      onSelect: () =>
        void openCompanion({ threadId, environmentId }, { where }).then(
          (opened) => opened || toast(NOT_OPENED),
          sayFailure("journey.companion.open", NOT_OPENED),
        ),
    };
  });
}
