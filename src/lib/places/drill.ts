/**
 * A feature's stone opened on one of its own things, in place of its list (`PlaceFace.body`): what is
 * open, and where the person comes back to. In memory alone, and it goes as the stone goes, so that
 * nobody finds a stone opened that they left (INV-1).
 */
import { useEffect, useRef } from "react";
import { useStore } from "zustand";
import { createStore, type StoreApi } from "zustand/vanilla";
import type { PlaceReturn } from "@/components/graph-journey/places/contract";

export interface Drilled<T> {
  /** `null`: the list. */
  at: T | null;
  /** Where the list goes on once it stands again. */
  returnTo: PlaceReturn | null;
}

export interface Drill<T> {
  store: StoreApi<Drilled<T>>;
  /** Open `at` on the stone; `from`: the row or the act that was pressed. */
  open(at: T, from: string): void;
  /** Back to the list, on what was pressed. */
  back(): void;
  /** Forget it: the stone is gone, or what stood open is. */
  leave(): void;
}

/** How far the stone of `place` is scrolled: its list, and the column that holds it. */
export function stoneScroll(place: string): Pick<PlaceReturn, "top"> & { bodyTop: number } {
  const stone = document.querySelector<HTMLElement>(`[data-place-stone="${CSS.escape(place)}"]`);
  const topOf = (part: string) =>
    Math.round(stone?.querySelector<HTMLElement>(part)?.scrollTop ?? 0);
  return { top: topOf(".journey-face-scroller"), bodyTop: topOf(".place-stone-body") };
}

export function drillOf<T>(place: string): Drill<T> {
  const store = createStore<Drilled<T>>(() => ({ at: null, returnTo: null }));
  let from: Omit<PlaceReturn, "seq"> | null = null;
  // It only rises: the stone takes each return once.
  let seq = 0;
  return {
    store,
    open(at, row) {
      from = { row, ...stoneScroll(place) };
      store.setState({ at, returnTo: null });
    },
    back() {
      seq += 1;
      store.setState({ at: null, returnTo: from && { ...from, seq } });
    },
    leave() {
      from = null;
      store.setState({ at: null, returnTo: null });
    },
  };
}

/** What `drill` has open. It is forgotten once the feed that says it leaves the map. */
export function useDrill<T>(drill: Drill<T>): Drilled<T> {
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
      // Not when it is mounted twice, as React does while it is developed.
      queueMicrotask(() => {
        if (!mounted.current) drill.leave();
      });
    };
  }, [drill]);
  return useStore(drill.store);
}
