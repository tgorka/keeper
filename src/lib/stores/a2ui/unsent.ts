/**
 * On which panels the person's last press failed (D-125, *On the River*). A press may fail long after it was
 * made: typed text is waited for ten seconds, and a `keeperd` that does not run for longer. Whoever pressed may
 * be elsewhere by then, with no bar on the screen, and has to find the sentence when they come back.
 *
 * So it is heard here, for as long as the mirror lives, and not by a bar. It belongs to the panel that was
 * pressed: the next press on it ends it, and so does the panel's going. A press on a panel that is gone says
 * nothing of a new one under its id, however late it fails. What was pressed or typed is not in here.
 */
import { createStore, type StoreApi } from "zustand/vanilla";
import type { A2uiMirror, A2uiMirrorState, A2uiSurfaceEntry } from "@/lib/stores/a2ui-mirror";

/** Sequence number of the last failed press per surface; absent when none failed. */
type Unsent = Readonly<Record<string, number>>;

interface Heard {
  readonly store: StoreApi<Unsent>;
  readonly say: (surfaceId: string, failed: boolean) => void;
}

const heard = new WeakMap<A2uiMirror, Heard>();

/** Whether `now` is another panel than `was`, though nobody was told that the first one went. */
const isAnother = (now: A2uiSurfaceEntry, was: A2uiSurfaceEntry): boolean =>
  // Each new definition counts up, and a panel made anew begins to count again.
  now.components !== was.components && now.definitionRev <= was.definitionRev;

function hear(mirror: A2uiMirror): Heard {
  const known = heard.get(mirror);
  if (known !== undefined) return known;
  const store = createStore<Unsent>(() => ({}));
  let seq = 0;
  const say = (surfaceId: string, failed: boolean) =>
    store.setState((all) => {
      if (!failed && !(surfaceId in all)) return all;
      const { [surfaceId]: _, ...others } = all;
      if (!failed) return others;
      seq += 1;
      return { ...others, [surfaceId]: seq };
    }, true);
  /** Pressed, with no end yet. */
  const pressed = new Set<string>();
  /** Its press ended this moment: a failure is told right after that. */
  const ended = new Set<string>();
  const look = (now: A2uiMirrorState, was: A2uiMirrorState) => {
    if (now.surfaces !== was.surfaces) {
      for (const id of new Set([...Object.keys(was.surfaces), ...Object.keys(now.surfaces)])) {
        const [is, before] = [now.surfaces[id], was.surfaces[id]];
        if (is === before) continue;
        if (is === undefined || (before !== undefined && isAnother(is, before))) {
          pressed.delete(id);
          say(id, false);
        }
        const [waits, waited] = [is?.pendingActionId ?? null, before?.pendingActionId ?? null];
        if (waits !== null && waits !== waited) {
          pressed.add(id);
          say(id, false);
        } else if (waits === null && waited !== null && pressed.delete(id)) {
          ended.add(id);
          queueMicrotask(() => ended.delete(id));
        }
      }
    }
    if (now.errors !== was.errors) {
      const last = now.errors[now.errors.length - 1];
      if (last?.code === "ACTION_FAILED" && last.surfaceId !== null && ended.delete(last.surfaceId))
        say(last.surfaceId, true);
    }
  };
  mirror.store.subscribe(look);
  const made = { store, say };
  heard.set(mirror, made);
  return made;
}

/** The panels of `mirror` whose last press failed, by surface. Whoever draws a panel asks for it before a press. */
export const unsentOf = (mirror: A2uiMirror): StoreApi<Unsent> => hear(mirror).store;

/** A press on `surfaceId` was refused as it was made: nothing of it is on its way. */
export const pressRefused = (mirror: A2uiMirror, surfaceId: string): void =>
  hear(mirror).say(surfaceId, true);
