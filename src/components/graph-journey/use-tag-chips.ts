/**
 * The tags a filter is narrowed by, as its chips change them: the current stone's (`filters.tsx`) and the
 * search bar's (`search-where.tsx`). It comes with the chips, and so do the rules (`find-rules.ts`): the
 * map's first load has neither.
 */
import { type RefObject, useLayoutEffect, useRef } from "react";
import {
  addTagFilter,
  removeTagFilter,
  type TagLists,
  type TagsAdded,
  toggleTagFilter,
} from "./find-rules";

export interface TagChips {
  /** What holds the chips: one that was switched gets the focus back, since it is drawn anew. */
  box: RefObject<HTMLDivElement | null>;
  /** Takes `#tag`, `-tag` or `!tag`; `false` when it was not taken, and `say` told why. */
  add(raw: string, exclude?: boolean): boolean;
  /** Switches between included and excluded. */
  toggle(tag: string, fromExcluded: boolean): void;
  remove(tag: string, fromExcluded: boolean): void;
}

export function useTagChips(
  held: TagLists,
  change: (next: TagLists) => void,
  say: (notice: string | null) => void,
): TagChips {
  // Two in one breath, before the first is drawn, are both taken.
  const latest = useRef(held);
  latest.current = held;
  const box = useRef<HTMLDivElement>(null);
  const refocus = useRef<string | null>(null);
  useLayoutEffect(() => {
    const tag = refocus.current;
    if (tag === null) return;
    refocus.current = null;
    const buttons = box.current?.querySelectorAll<HTMLButtonElement>("[data-tag-toggle]") ?? [];
    [...buttons].find((button) => button.dataset.tagToggle === tag)?.focus({ preventScroll: true });
  });
  /** Whether anything changed; what was wrong is said after it. */
  const take = ({ tags, excludedTags, notice }: TagsAdded): boolean => {
    const { current } = latest;
    const changed = tags !== current.tags || excludedTags !== current.excludedTags;
    if (changed) {
      latest.current = { tags, excludedTags };
      change(latest.current);
    }
    say(notice);
    return changed;
  };
  return {
    box,
    add(raw, exclude) {
      const next = addTagFilter(latest.current, raw, exclude);
      take(next);
      return next.notice === null;
    },
    toggle(tag, fromExcluded) {
      const active = document.activeElement;
      const had = active instanceof HTMLElement && active.dataset.tagToggle === tag;
      if (take(toggleTagFilter(latest.current, tag, fromExcluded)) && had) refocus.current = tag;
    },
    remove(tag, fromExcluded) {
      take({ ...removeTagFilter(latest.current, tag, fromExcluded), notice: null });
    },
  };
}
