/**
 * A windowed list (journey E02-REQ-29; RJ/AD-11): a 97-entry collection is listed whole for
 * assistive technology (`aria-setsize`, `aria-posinset`) while at most {@link MAX_MOUNTED} rows sit
 * in the DOM — the ones in view and a few either side. Scrolling mounts later rows; nearing the end
 * of what is loaded asks for the next page (`onNearEnd`). Rows are all of one height, or each of
 * its own (a search result shows a passage of none, one or two lines). `↑`/`↓`, Home, End and the
 * page keys move between rows, scrolling the next one into view first.
 *
 * A list that is read again while somebody reads it does not move under them: what is laid above
 * the first row they see whole, or taken away there, leaves that row where it is ({@link heldTop}).
 * The browser's own scroll anchoring cannot do it: the rows are placed, not laid out.
 */
import {
  type KeyboardEvent,
  type ReactNode,
  type RefObject,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";

import { came } from "./came";

/** The most rows mounted at once. */
export const MAX_MOUNTED = 30;
/** Rows mounted above and below the ones in view. */
const OVERSCAN = 4;
/** How long after a person's last bit of scroll they are taken to be scrolling still. */
const IN_FLIGHT_MS = 120;
/** The viewport assumed before (or without) a layout: jsdom measures nothing. */
const FALLBACK_HEIGHT = 480;

/** Where each row begins, and which row is at a height. */
export interface Rows {
  /** The top of row `index`; of the one after the last, the bottom of the list. */
  top(index: number): number;
  /** The row at `y`, the last one below them all. */
  at(y: number): number;
}

export function rowsOf(height: number | readonly number[], count: number): Rows {
  if (typeof height === "number") {
    return {
      top: (index) => index * height,
      at: (y) => Math.max(0, Math.floor(y / height)),
    };
  }
  const tops = [0];
  for (let i = 0; i < count; i += 1) tops.push(tops[i] + (height[i] ?? 0));
  return {
    top: (index) => tops[Math.min(Math.max(index, 0), count)],
    at: (y) => {
      let [low, high] = [0, Math.max(0, count - 1)];
      while (low < high) {
        const middle = Math.ceil((low + high) / 2);
        if (tops[middle] <= y) low = middle;
        else high = middle - 1;
      }
      return low;
    },
  };
}

/** Whether any of row `index` is seen in a `view` high list scrolled by `top`. */
const inSight = (rows: Rows, index: number, top: number, view: number) =>
  rows.top(index) < top + view && rows.top(index + 1) > top;

/** The scroll nearest to `top` that has row `index` in view whole. */
const nearest = (rows: Rows, index: number, top: number, view: number) =>
  Math.min(rows.top(index), Math.max(top, rows.top(index + 1) - view));

/** The index of the row of `list` that has focus, in itself or in a control of it. */
function rowWithFocus(list: HTMLElement | null): number | null {
  const { activeElement } = document;
  if (list === null || activeElement === null || !list.contains(activeElement)) return null;
  const row = activeElement.closest<HTMLElement>("[data-index]");
  return row === null ? null : Number(row.dataset.index);
}

/** What stood where: the rows of a list, and where each begins. */
interface Laid<T> {
  items: readonly T[];
  rows: Rows;
}

/**
 * How far a list scrolled by `from` is scrolled once it is `now`, for the first row that was seen
 * whole, or the next one that is still there, to stay where it is. At its very top it stays there:
 * what is better comes into sight. With none of its rows left it is another list, and `from` stands.
 */
export function heldTop<T>(
  was: Laid<T>,
  now: Laid<T>,
  from: number,
  keyOf: (item: T) => string,
): number {
  if (from < 1 || was.items.length === 0) return from;
  const cut = was.rows.at(from);
  // One row can be taller than the view: then it is the one that is read.
  const first = was.rows.top(cut) < from - 1 && cut + 1 < was.items.length ? cut + 1 : cut;
  let places: Map<string, number> | null = null;
  for (let index = first; index < was.items.length; index += 1) {
    const key = keyOf(was.items[index]);
    const same = now.items[index];
    places ??=
      same !== undefined && keyOf(same) === key
        ? null
        : new Map(now.items.map((item, at) => [keyOf(item), at]));
    const there = places === null ? index : places.get(key);
    if (there !== undefined) {
      return Math.max(0, from + now.rows.top(there) - was.rows.top(index));
    }
  }
  return from;
}

export interface VirtualListProps<T> {
  /** The rows loaded so far, in order. */
  items: readonly T[];
  /** How many rows the list holds, loaded or not. */
  total: number;
  /** Every row's height, or each one's, in pixels. */
  rowHeight: number | readonly number[];
  label: string;
  keyOf(item: T): string;
  /** A row's content: one focusable control (`data-vrow`) per row. */
  renderRow(item: T, index: number): ReactNode;
  /** Asked when the rows in view near the end of what is loaded and more exist. */
  onNearEnd?(): void;
  /** `↑` on the first row: what is above the list takes focus. */
  onLeaveTop?(): void;
  /** A row to bring to the middle of the view and focus, by its index; `-1` for none. */
  reveal?: number;
  /** Back and Forward keep the saved position when the row is already in sight. */
  restore?: boolean;
  onRevealed?(): void;
  hasMore?: boolean;
  /** The rock face supplies a measured pitch, a padded viewport and an external thumb. */
  face?: {
    scroller: RefObject<HTMLDivElement | null>;
    initialScrollTop: number;
    /** Called after mounted rows or geometry change (`true`), or on intra-window scroll (`false`). */
    onPosition(layoutChanged?: boolean): void;
  };
}

function windowBounds(
  rows: Rows,
  shown: number,
  viewport: number,
  count: number,
): { first: number; last: number } {
  const inView = rows.at(shown + viewport) - rows.at(shown) + 1;
  const span = Math.min(inView + OVERSCAN * 2, MAX_MOUNTED);
  // A scroll left over from a longer list never leaves a shorter one blank.
  const first = Math.min(Math.max(0, rows.at(shown) - OVERSCAN), Math.max(0, count - span));
  const last = Math.min(count, first + span);
  return { first, last };
}

const markTop = (el: HTMLElement, at: { current: number }) => {
  // What came above it pushed it down, with every row of it.
  const { top } = el.getBoundingClientRect();
  if (top !== at.current) came(el);
  at.current = top;
};

export function VirtualList<T>(props: VirtualListProps<T>) {
  const { items, total, rowHeight, label, keyOf, renderRow, onNearEnd } = props;
  const local = useRef<HTMLDivElement>(null);
  const scroller = props.face?.scroller ?? local;
  const onPosition = props.face?.onPosition;
  const initial = useRef(props.face?.initialScrollTop ?? 0);
  // Monotonic revision bumped whenever the mounted window or scroll position needs a render;
  // render reads `liveTop.current` directly so returning to an older offset (e.g. 0) after
  // a rowHeight change can never bail out against stale React state.
  const [scrollRev, setScrollRev] = useState(0);
  const liveTop = useRef(initial.current);
  const scrollOnly = useRef(false);
  const committed = useRef({ first: -1, last: -1 });
  const [height, setHeight] = useState(0);
  const [focusAt, setFocusAt] = useState<number | null>(null);

  const topAt = useRef(Number.NaN);
  useLayoutEffect(() => {
    const el = scroller.current;
    if (el === null) return;
    el.scrollTop = initial.current;
    const syncTop = () => {
      if (liveTop.current !== el.scrollTop) {
        liveTop.current = el.scrollTop;
        setScrollRev((n) => n + 1);
      }
    };
    syncTop();
    const measure = () => {
      setHeight(el.clientHeight);
      syncTop();
      markTop(el, topAt);
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, [scroller]);

  const viewport = height > 0 ? height - (props.face ? 20 : 0) : FALLBACK_HEIGHT;
  const rows = useMemo(() => rowsOf(rowHeight, items.length), [rowHeight, items.length]);

  // What the person saw last.
  const laid = useRef<Laid<T> & { top: number }>({ items, rows, top: initial.current });
  const scrolledAt = useRef(Number.NEGATIVE_INFINITY);
  // Rows of one height are as high as the stone makes them: another height is its owner's to answer.
  // Rows of their own turn out taller or lower than guessed as they are drawn; to a person on their
  // way through them that is lost in the motion, and a correction would stop the wheel (WebKit).
  const moved =
    laid.current.items !== items ||
    (typeof rowHeight !== "number" &&
      laid.current.rows !== rows &&
      performance.now() - scrolledAt.current > IN_FLIGHT_MS);
  // A reading takes no focus away: the row that has it is drawn on, however far what came has put
  // it. The person's own scroll lets it go.
  const held = useRef<string | null>(null);
  const before = laid.current.items === items ? null : rowWithFocus(scroller.current);
  const focused =
    laid.current.items === items
      ? held.current
      : before === null || laid.current.items[before] === undefined
        ? null
        : keyOf(laid.current.items[before]);
  const kept = focused === null ? -1 : items.findIndex((item) => keyOf(item) === focused);

  // The list grew or shrank (the inspector rose under it), and its rows with it where they are of one
  // height: the row under the cursor stays in view, unless the person had scrolled away from it. That
  // is told by how the list stood before, with the rows it had then, and before the row can go.
  const pitch = typeof rowHeight === "number" ? rowHeight : 0;
  const stood = useRef({ rows, viewport, pitch, top: initial.current });
  const follow = (() => {
    const was = stood.current;
    if (height === 0 || (was.viewport === viewport && was.pitch === pitch)) return -1;
    const index = rowWithFocus(scroller.current);
    return index !== null && inSight(was.rows, index, was.top, was.viewport) ? index : -1;
  })();

  // Asked while this is drawn too: a row in view stays the very element it was, under a press.
  // Use `liveTop.current` so a prop/rowHeight update after an intra-window scroll never snaps
  // the rendered window back to the older `scrollTop` state.
  const currentTop = liveTop.current;
  const shown = moved ? heldTop(laid.current, { items, rows }, currentTop, keyOf) : currentTop;
  const { first, last } = windowBounds(rows, shown, viewport, items.length);
  useLayoutEffect(() => {
    const el = scroller.current;
    if (el === null) return;
    // A short flex-grow:0 list pushed down by a growing banner/strip above changes top without
    // resizing; skip the forced layout read on a pure intra-list scroll render.
    const pureScroll = scrollOnly.current;
    scrollOnly.current = false;
    if (moved || !pureScroll) markTop(el, topAt);
    const was = laid.current;
    let top = el.scrollTop;
    if (moved) {
      // A list that grew shorter was cut to its new end before this: then it was where it was last.
      const end = top >= el.scrollHeight - el.clientHeight - 1;
      const from = end ? Math.max(top, was.top) : top;
      let to = heldTop(was, { items, rows }, from, keyOf);
      // What came may have gone between it and the row with focus: that one is not lost sight of.
      if (kept >= 0 && before !== null && nearest(was.rows, before, from, viewport) === from) {
        to = nearest(rows, kept, to, viewport);
      }
      if (Math.abs(to - top) > 0.5) {
        el.scrollTop = to;
        top = el.scrollTop;
      }
      const topChanged = liveTop.current !== top;
      liveTop.current = top;
      const next = windowBounds(rows, top, viewport, items.length);
      if (topChanged || next.first !== first || next.last !== last) {
        setScrollRev((n) => n + 1);
      }
      // A visible row shifted, arrived into an empty list, or newly appeared in visible space.
      let shifted = was.items.length === 0 && items.length > 0;
      for (let i = was.rows.at(was.top); !shifted && i < was.items.length; i += 1) {
        const y = was.rows.top(i) - was.top;
        if (y > viewport) break;
        const now = items[rows.at(y + top + 1)];
        shifted = now === undefined || keyOf(now) !== keyOf(was.items[i]);
      }
      if (shifted) came(el);
      else {
        const wasEnd = was.rows.top(was.items.length);
        for (let i = rows.at(top); i < items.length && rows.top(i) - top <= viewport; i += 1) {
          const prevY = rows.top(i) - top + was.top;
          const prev =
            prevY + 1 >= 0 && prevY + 1 < wasEnd ? was.items[was.rows.at(prevY + 1)] : undefined;
          if (prev !== undefined && keyOf(prev) === keyOf(items[i])) continue;
          came(el.querySelector(`[data-index="${i}"]`));
        }
      }
    }
    laid.current = { items, rows, top };
    held.current = focused;
    committed.current = { first, last };
  });

  const drawn = Array.from({ length: last - first }, (_, offset) => first + offset);
  const also = kept >= 0 ? kept : follow;
  if (also >= 0 && also < first) drawn.unshift(also);
  else if (also >= last && also < items.length) drawn.push(also);

  // Measure only after the rows at the new offset have mounted.
  // biome-ignore lint/correctness/useExhaustiveDependencies: position and contents both change the visible anchors.
  useLayoutEffect(() => onPosition?.(true), [onPosition, items, scrollRev, height, rowHeight]);

  // Asked again for new rows too (a first page read afresh while the list sits at its end).
  useEffect(() => {
    if (
      onNearEnd !== undefined &&
      (props.hasMore ?? items.length < total) &&
      last >= items.length - OVERSCAN
    ) {
      onNearEnd();
    }
  }, [last, items, total, onNearEnd, props.hasMore]);

  /** Scroll as little as brings row `index` into view whole. */
  const bring = (index: number) => {
    const el = scroller.current;
    if (el === null) return;
    const top = nearest(rows, index, el.scrollTop, viewport);
    if (top !== el.scrollTop) el.scrollTop = top;
    const actual = el.scrollTop;
    const changed = liveTop.current !== actual;
    liveTop.current = actual;
    laid.current.top = actual;
    stood.current.top = actual;
    const next = windowBounds(rows, actual, viewport, items.length);
    if (changed || next.first !== committed.current.first || next.last !== committed.current.last) {
      setScrollRev((n) => n + 1);
    }
  };
  useEffect(() => {
    if (follow >= 0) bring(rowWithFocus(scroller.current) ?? follow);
    stood.current = { rows, viewport, pitch, top: scroller.current?.scrollTop ?? 0 };
  });

  const reveal = props.reveal ?? -1;
  // biome-ignore lint/correctness/useExhaustiveDependencies: again once the list has its height.
  useEffect(() => {
    const el = scroller.current;
    if (reveal < 0 || el === null) return;
    const middle = (rows.top(reveal) + rows.top(reveal + 1)) / 2;
    el.scrollTop = props.restore
      ? nearest(rows, reveal, initial.current, viewport)
      : Math.max(0, middle - viewport / 2);
    const actual = el.scrollTop;
    const changed = liveTop.current !== actual;
    liveTop.current = actual;
    laid.current.top = actual;
    stood.current.top = actual;
    const next = windowBounds(rows, actual, viewport, items.length);
    if (changed || next.first !== committed.current.first || next.last !== committed.current.last) {
      setScrollRev((n) => n + 1);
    }
    setFocusAt(reveal);
  }, [reveal, height, props.restore]);

  // A row moved to by key, or wanted by another, is focused once it is mounted.
  useEffect(() => {
    if (focusAt === null) return;
    const row = scroller.current?.querySelector<HTMLElement>(
      `[data-index="${focusAt}"] [data-vrow]`,
    );
    if (row !== null && row !== undefined) {
      row.focus();
      setFocusAt(null);
      if (focusAt === reveal) props.onRevealed?.();
    }
  });

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.ctrlKey || event.metaKey || event.altKey) return;
    const at = (event.target as HTMLElement).closest<HTMLElement>("[data-index]");
    if (at === null) return;
    const index = Number(at.dataset.index);
    const last = items.length - 1;
    let next: number;
    switch (event.key) {
      case "ArrowDown":
        next = index + 1;
        break;
      case "ArrowUp":
        next = index - 1;
        break;
      case "Home":
        next = 0;
        break;
      case "End":
        next = last;
        break;
      case "PageDown":
        next = Math.min(last, Math.max(index + 1, rows.at(rows.top(index) + viewport)));
        break;
      case "PageUp":
        next = Math.max(0, Math.min(index - 1, rows.at(rows.top(index + 1) - viewport)));
        break;
      default:
        return;
    }
    event.stopPropagation();
    if (next < 0 && props.onLeaveTop !== undefined) {
      event.preventDefault();
      props.onLeaveTop();
      return;
    }
    if (next < 0 || next > last) return;
    event.preventDefault();
    bring(next);
    setFocusAt(next);
  };

  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: the key handler moves focus between the rows' own controls; the list itself is not a control.
    <div
      ref={scroller}
      className={props.face ? "journey-vlist journey-face-scroller" : "journey-vlist"}
      data-testid={props.face ? "journey-map-leaf-list" : undefined}
      onScroll={(event) => {
        const top = event.currentTarget.scrollTop;
        liveTop.current = top;
        // Not one of the list's own.
        if (Math.abs(top - laid.current.top) > 1) {
          scrolledAt.current = performance.now();
          held.current = null;
        }
        laid.current.top = top;
        stood.current.top = top;
        const next = windowBounds(rows, top, viewport, items.length);
        if (next.first !== committed.current.first || next.last !== committed.current.last) {
          scrollOnly.current = true;
          setScrollRev((n) => n + 1);
        } else {
          onPosition?.(false);
        }
      }}
      onScrollEnd={(event) => {
        if (!props.face || typeof rowHeight !== "number") return;
        // Native mandatory snapping re-snaps as virtual rows are recycled in WebKit.
        // Align once at rest, independent of which snap targets are currently mounted.
        const el = event.currentTarget;
        const top = Math.round(el.scrollTop / rowHeight) * rowHeight;
        if (Math.abs(top - el.scrollTop) > 1) el.scrollTop = top;
      }}
      onKeyDown={onKeyDown}
    >
      <ul
        aria-label={label}
        className="journey-vlist-body"
        style={{ height: rows.top(items.length) }}
      >
        {drawn.map((index) => {
          const item = items[index];
          return (
            <li
              key={keyOf(item)}
              data-index={index}
              aria-setsize={total}
              aria-posinset={index + 1}
              className="journey-vlist-row"
              // A row of its own height is as tall as what is in it, once that is measured.
              style={{
                height: typeof rowHeight === "number" ? rowHeight : undefined,
                transform: `translateY(${rows.top(index)}px)`,
              }}
            >
              {renderRow(item, index)}
            </li>
          );
        })}
      </ul>
    </div>
  );
}
