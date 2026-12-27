/**
 * The map's stone while a view of keeper's stands on it (D-123): what the stones say is out of sight and out of reach, and the
 * room is told where the face is. The view itself is the shell's, beside the map; it comes to the map with nothing but its width.
 */
import "./room-stone.css";
import { DRAWN_FACE, MULTI_STONE_FACE } from "@/lib/places/stone-room";
import type { RoomOnRiver } from "@/lib/room/ground";
import type { Rect } from "../layout";
import type { PlacedRoomStone } from "../writing-layout";

/** On the stone in the river that a room has put out of reach: only such a one is given back. */
const UNDER = "data-under-room";

/**
 * Asked at every drawing: the stone in the river may be another element by now, as when a drive came. `rock` is where the rock
 * stands for the view, `null` where the map has none for it, and then the stones stay as they were, for the view covers them all.
 * When `stones` carries 2+ rocks, reports their bounding face box and each named face in bounding-box-local coordinates.
 */
export function standRoom(
  stage: HTMLElement | null,
  room: RoomOnRiver | null,
  rock: Rect | null,
  askBeside = false,
  stones?: readonly PlacedRoomStone[] | null,
  hideMultiRocks = false,
): void {
  if (stage === null) return;
  const on = room !== null && rock !== null;
  const multi = on && stones != null && stones.length >= 2;
  stage.toggleAttribute("data-roomed", on);
  stage.toggleAttribute("data-roomed-multi", multi && !hideMultiRocks);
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
  const ox = from.left - (view?.left ?? 0);
  const oy = from.top - (view?.top ?? 0);
  if (multi) {
    const absFaces = stones.map(({ id, rect }) => ({
      id,
      rect: {
        left: ox + rect.left + rect.width * MULTI_STONE_FACE.left,
        top: oy + rect.top + rect.height * MULTI_STONE_FACE.top,
        width: rect.width * MULTI_STONE_FACE.width,
        height: rect.height * MULTI_STONE_FACE.height,
      },
    }));
    const left = Math.min(...absFaces.map((f) => f.rect.left));
    const top = Math.min(...absFaces.map((f) => f.rect.top));
    const right = Math.max(...absFaces.map((f) => f.rect.left + f.rect.width));
    const bottom = Math.max(...absFaces.map((f) => f.rect.top + f.rect.height));
    const faces: Record<string, Rect> = {};
    for (const { id, rect } of absFaces) {
      faces[id] = {
        left: rect.left - left,
        top: rect.top - top,
        width: rect.width,
        height: rect.height,
      };
    }
    room.door.place({ left, top, width: right - left, height: bottom - top }, faces);
    return;
  }
  room.door.place({
    left: ox + rock.left + rock.width * DRAWN_FACE.left,
    top: oy + rock.top + rock.height * DRAWN_FACE.top,
    width: rock.width * DRAWN_FACE.width,
    height: rock.height * DRAWN_FACE.height,
  });
}
