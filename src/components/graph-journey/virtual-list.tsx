/**
 * A windowed list (journey E02-REQ-29; RJ/AD-11): a 97-entry collection is listed whole for
 * assistive technology (`aria-setsize`, `aria-posinset`) while at most {@link MAX_MOUNTED} rows sit
 * in the DOM — the ones in view and a few either side. Scrolling mounts later rows; nearing the end
 * of what is loaded asks for the next page (`onNearEnd`). Rows are all of one height, or each of
 * its own (a search result shows a passage of none, one or two lines). `↑`/`↓`, Home, End and the
 * page keys move between rows, scrolling the next one into view first.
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

/** The most rows mounted at once. */
export const MAX_MOUNTED = 30;
/** Rows mounted above and below the ones in view. */
const OVERSCAN = 4;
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
  onRevealed?(): void;
  hasMore?: boolean;
  /** The rock face supplies a measured pitch, a padded viewport and an external thumb. */
  face?: {
    scroller: RefObject<HTMLDivElement | null>;
    initialScrollTop: number;
    onPosition(): void;
  };
}

export function VirtualList<T>(props: VirtualListProps<T>) {
  const { items, total, rowHeight, label, keyOf, renderRow, onNearEnd } = props;
  const local = useRef<HTMLDivElement>(null);
  const scroller = props.face?.scroller ?? local;
  const onPosition = props.face?.onPosition;
  const initial = useRef(props.face?.initialScrollTop ?? 0);
  const [scrollTop, setScrollTop] = useState(initial.current);
  const [height, setHeight] = useState(0);
  const [focusAt, setFocusAt] = useState<number | null>(null);

  useLayoutEffect(() => {
    const el = scroller.current;
    if (el === null) return;
    el.scrollTop = initial.current;
    setScrollTop(el.scrollTop);
    const measure = () => setHeight(el.clientHeight);
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, [scroller]);

  const viewport = height > 0 ? height - (props.face ? 20 : 0) : FALLBACK_HEIGHT;
  const rows = useMemo(() => rowsOf(rowHeight, items.length), [rowHeight, items.length]);
  const inView = rows.at(scrollTop + viewport) - rows.at(scrollTop) + 1;
  const span = Math.min(inView + OVERSCAN * 2, MAX_MOUNTED);
  // A scroll left over from a longer list never leaves a shorter one blank.
  const first = Math.min(
    Math.max(0, rows.at(scrollTop) - OVERSCAN),
    Math.max(0, items.length - span),
  );
  const last = Math.min(items.length, first + span);

  // Measure only after the rows at the new offset have mounted.
  // biome-ignore lint/correctness/useExhaustiveDependencies: position and contents both change the visible anchors.
  useLayoutEffect(() => onPosition?.(), [onPosition, items, scrollTop, height, rowHeight]);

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
    const [top, bottom] = [rows.top(index), rows.top(index + 1)];
    if (top < el.scrollTop) el.scrollTop = top;
    else if (bottom > el.scrollTop + viewport) el.scrollTop = bottom - viewport;
    setScrollTop(el.scrollTop);
  };
  // The list grew or shrank (the inspector rose under it): the row under the cursor stays in view.
  // biome-ignore lint/correctness/useExhaustiveDependencies: only another height can have hidden it.
  useEffect(() => {
    const active = document.activeElement;
    if (height === 0 || active === null || scroller.current?.contains(active) !== true) return;
    const at = active.closest<HTMLElement>("[data-index]");
    if (at !== null) bring(Number(at.dataset.index));
  }, [height]);

  const reveal = props.reveal ?? -1;
  // biome-ignore lint/correctness/useExhaustiveDependencies: again once the list has its height.
  useEffect(() => {
    const el = scroller.current;
    if (reveal < 0 || el === null) return;
    const middle = (rows.top(reveal) + rows.top(reveal + 1)) / 2;
    el.scrollTop = Math.max(0, middle - viewport / 2);
    setScrollTop(el.scrollTop);
    setFocusAt(reveal);
  }, [reveal, height]);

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
      onScroll={(event) => setScrollTop(event.currentTarget.scrollTop)}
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
        {items.slice(first, last).map((item, offset) => {
          const index = first + offset;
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
