/**
 * The map's stone while a view of keeper's stands on it (D-123): what the stones say is out of sight and out of reach, and the
 * room is told where the face is. The view itself is the shell's, beside the map; it comes to the map with nothing but its width.
 */
import "./room-stone.css";
import { DRAWN_FACE } from "@/lib/places/stone-room";
import type { RoomOnRiver } from "@/lib/room/ground";
import type { Rect } from "../layout";

/** On the stone in the river that a room has put out of reach: only such a one is given back. */
const UNDER = "data-under-room";

/**
 * Asked at every drawing: the stone in the river may be another element by now, as when a drive came. `rock` is where the rock
 * stands for the view, `null` where the map has none for it, and then the stones stay as they were, for the view covers them all.
 */
export function standRoom(
  stage: HTMLElement | null,
  room: RoomOnRiver | null,
  rock: Rect | null,
  askBeside = false,
): void {
  if (stage === null) return;
  const on = room !== null && rock !== null;
  stage.toggleAttribute("data-roomed", on);
  stage.toggleAttribute("data-room-ask", on && askBeside);
  for (const stone of stage.querySelectorAll<HTMLElement>(`[data-place="river"], [${UNDER}]`)) {
    if (on) {
      if (!stone.hasAttribute("inert")) stone.setAttribute("inert", "");
      stone.setAttribute(UNDER, "");
    } else if (stone.hasAttribute(UNDER)) {
      stone.removeAttribute(UNDER);
      stone.removeAttribute("inert");
    }
  }
  if (room === null) return;
  if (rock === null) {
    room.door.place(null);
    return;
  }
  // The map begins under whatever the view of it says above it.
  const view = stage.closest(".journey-view")?.getBoundingClientRect();
  const from = stage.getBoundingClientRect();
  room.door.place({
    left: from.left - (view?.left ?? 0) + rock.left + rock.width * DRAWN_FACE.left,
    top: from.top - (view?.top ?? 0) + rock.top + rock.height * DRAWN_FACE.top,
    width: rock.width * DRAWN_FACE.width,
    height: rock.height * DRAWN_FACE.height,
  });
}
