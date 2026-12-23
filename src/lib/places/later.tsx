/**
 * A feed whose code comes once the map has drawn: a chunk of its own, so what opening the river loads
 * keeps its size (`check:journey-chunks`, which names every one of these and holds it to a line).
 * Until it is there its place says that it is loading, never that it is empty, and where it did not
 * come, that, with a way to try again.
 */
import { type ComponentType, useCallback, useEffect, useState } from "react";
import { useStore } from "zustand";
import type { PlaceVm } from "@/components/graph-journey/places/contract";
import { logFailure } from "@/lib/failure";
import { drawnStore, publishPlace } from "./published";

/** What a place is called and drawn as, whatever it holds. */
export type PlaceSign = Pick<PlaceVm, "id" | "title" | "icon" | "cloth">;

export const PEOPLE_SIGN = {
  id: "people",
  title: "People",
  icon: "person",
  cloth: "green",
} as const satisfies PlaceSign;

export const COMPANION_SIGN = {
  id: "companion",
  title: "Companion",
  icon: "agent",
  cloth: "jade",
} as const satisfies PlaceSign;

export const ACTIVITY_SIGN = {
  id: "activity",
  title: "Activity",
  icon: "pulse",
  cloth: "plum",
} as const satisfies PlaceSign;

export const CALENDAR_SIGN = {
  id: "calendar",
  title: "Calendar",
  icon: "clock",
  cloth: "plum",
} as const satisfies PlaceSign;

const bare = (sign: PlaceSign): Omit<PlaceVm, "reading"> => ({
  ...sign,
  folders: [],
  face: { acts: [], rows: [], links: [], empty: `Loading ${sign.title}.` },
  ties: [],
});

/** The place while nobody knows yet what it holds. */
export const loadingPlace = (sign: PlaceSign): PlaceVm => ({
  ...bare(sign),
  reading: { tone: "quiet", text: "Loading" },
});

const unloadedPlace = (sign: PlaceSign, again: () => null): PlaceVm => ({
  ...bare(sign),
  reading: { tone: "warn", text: "Not loaded", icon: "warning" },
  face: {
    acts: [{ id: "again", label: "Try again", icon: "sync", run: again }],
    rows: [],
    links: [],
    empty: `${sign.title} could not be loaded.`,
  },
});

/**
 * The feed `load` brings, asked for once the map has drawn and not before. `useWanted` is a hook that
 * says whether this device has the feature at all: until then nothing is asked for and nothing said.
 * It hears what the feed is given, as a module's its nodes: one without any may have nothing to say.
 */
export function laterFeed<P extends object = object>(
  sign: PlaceSign,
  load: () => Promise<{ default: ComponentType<P> }>,
  useWanted: (given: P) => boolean = () => true,
): ComponentType<P> {
  // A feed that came once is there at once when the map is opened again.
  let held: ComponentType<P> | null = null;
  return function LaterFeed(props: P) {
    const drawn = useStore(drawnStore, (s) => s.drawn);
    const wanted = useWanted(props);
    const [Feed, setFeed] = useState<ComponentType<P> | null>(() => held);
    const [failed, setFailed] = useState(false);

    const tryAgain = useCallback(() => {
      setFailed(false);
      return null;
    }, []);

    useEffect(() => {
      if (Feed !== null) return;
      if (!wanted) {
        publishPlace(sign.id, null);
        return;
      }
      publishPlace(sign.id, failed ? unloadedPlace(sign, tryAgain) : loadingPlace(sign));
      if (failed || !drawn) return;
      let here = true;
      // After the frame the map is in: its first drawing waits for none of this.
      const timer = setTimeout(() => {
        load().then(
          (module) => {
            held = module.default;
            if (here) setFeed(() => module.default);
          },
          (raw: unknown) => {
            logFailure(`places.${sign.id}.load`)(raw);
            if (here) setFailed(true);
          },
        );
      });
      return () => {
        here = false;
        clearTimeout(timer);
      };
    }, [Feed, failed, drawn, wanted, tryAgain]);
    useEffect(() => () => publishPlace(sign.id, null), []);

    return Feed === null ? null : <Feed {...props} />;
  };
}
