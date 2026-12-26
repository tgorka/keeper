/**
 * The other places a conversation on the map can open in (D-120), for a node's menu: T3 Code's own
 * client here in keeper's window, or in its separate one. None where there is only the separate one.
 */
import { AppWindow, Maximize2 } from "lucide-react";
import { toast } from "sonner";
import type { RiverMenuEntry } from "@/components/graph-journey/context-menu";
import { sayFailure } from "@/lib/failure";
import type { SavedConversationRef } from "@/lib/places/conversation-ref";
import {
  type CompanionWhere,
  companionWhere,
  NOT_OPENED,
  openCompanion,
  opensHere,
  PLACE_WORDS,
} from "@/lib/stores/companion-inside";

/** Both where the press itself opens keeper's own chat (`docked`), else the one it does not take. */
export function companionElsewhere(
  { threadId, environmentId }: Pick<SavedConversationRef, "threadId" | "environmentId">,
  docked: boolean,
): RiverMenuEntry[] {
  if (!opensHere()) return [];
  const places: CompanionWhere[] = ["here", "window"];
  return places
    .filter((where) => docked || where !== companionWhere())
    .map((where) => ({
      kind: "item",
      id: `open-conversation-${where}`,
      label: PLACE_WORDS[where],
      icon:
        where === "here" ? <Maximize2 className="size-3.5" /> : <AppWindow className="size-3.5" />,
      onSelect: () =>
        void openCompanion({ threadId, environmentId }, { where }).then(
          (opened) => opened || toast(NOT_OPENED),
          sayFailure("journey.companion.open", NOT_OPENED),
        ),
    }));
}
