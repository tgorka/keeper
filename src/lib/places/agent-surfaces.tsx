/**
 * `Agent surfaces` on the river map (D-125, *On the River*): there while an agent's surface is open, with their
 * number, and gone with the last. What an agent opens is a quiet word at the place, `1 new`, until the person
 * has stood there and seen it. It moves nobody, and no title is said here: that is the agent's word.
 *
 * Its stone draws its own face (D-122, `components/a2ui/stone-body.tsx`), which the press loads. So it has no
 * pin and stands in no kept history.
 */
import { useEffect } from "react";
import { useStore } from "zustand";
import type { PlaceVm } from "@/components/graph-journey/places/contract";
import { a2uiApp, heldBeside } from "@/lib/stores/a2ui-app";
import { a2uiStoneStore, onStone, watchArrivals } from "@/lib/stores/a2ui-stone";
import { AGENT_SURFACES_SIGN } from "./later";
import { publishPlace } from "./published";

const ID = AGENT_SURFACES_SIGN.id;

/** The surfaces, and the one that is open: loaded by the press, never with the map. */
export const loadSurfacesFace = () =>
  import("@/components/a2ui/stone-body").then((module) => module.SurfacesFace);

/** What the place says of `open` surfaces, `fresh` of which the person has not seen. */
export const surfacesVm = (open: number, fresh: number): PlaceVm => ({
  ...AGENT_SURFACES_SIGN,
  folders: [],
  reading:
    fresh > 0
      ? { tone: "fresh", text: `${fresh} new`, icon: "agent" }
      : { tone: "quiet", text: open === 0 ? "None open" : `${open} open`, icon: "agent" },
  face: { draw: loadSurfacesFace, acts: [], rows: [], links: [], empty: "" },
  ties: [],
});

/** Publishes the place while there is a surface, or the person stands there. */
export function AgentSurfacesPlace() {
  useEffect(watchArrivals, []);
  const surfaces = useStore(a2uiApp().store, (state) => state.surfaces);
  const slots = useStore(heldBeside, (state) => state.slots);
  const stone = useStore(a2uiStoneStore);
  const here = onStone({ surfaces }, slots, stone);
  const open = here.length;
  const fresh = stone.listing
    ? 0
    : here.filter(({ surfaceId }) => stone.fresh.includes(surfaceId)).length;
  // Nobody is moved off the stone because its last surface went.
  const stands = open > 0 || stone.standing;
  useEffect(() => {
    publishPlace(ID, stands ? surfacesVm(open, fresh) : null);
  }, [stands, open, fresh]);
  useEffect(() => () => publishPlace(ID, null), []);
  return null;
}
