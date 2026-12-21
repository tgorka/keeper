/**
 * A windowed list of fixed-height rows (journey E02-REQ-29; RJ/AD-11): a 97-entry collection is
 * listed whole for assistive technology (`aria-setsize`, `aria-posinset`) while at most
 * {@link MAX_MOUNTED} rows sit in the DOM — the ones in view and a few either side. Scrolling
 * mounts later rows; nearing the end of what is loaded asks for the next page (`onNearEnd`).
 * `↑`/`↓` move between rows, scrolling the next one into view first.
 */
import {
  type KeyboardEvent,
  type ReactNode,
  type RefObject,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from "react";

/** The most rows mounted at once. */
export const MAX_MOUNTED = 30;
/** Rows mounted above and below the ones in view. */
const OVERSCAN = 4;
/** The viewport assumed before (or without) a layout: jsdom measures nothing. */
const FALLBACK_HEIGHT = 480;

export interface VirtualListProps<T> {
  /** The rows loaded so far, in order. */
  items: readonly T[];
  /** How many rows the list holds, loaded or not. */
  total: number;
  /** Every row's height, in pixels. */
  rowHeight: number;
  label: string;
  keyOf(item: T): string;
  /** A row's content: one focusable control (`data-vrow`) per row. */
  renderRow(item: T, index: number): ReactNode;
  /** Asked when the rows in view near the end of what is loaded and more exist. */
  onNearEnd?(): void;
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
  const span = Math.min(Math.ceil(viewport / rowHeight) + OVERSCAN * 2, MAX_MOUNTED);
  // A scroll left over from a longer list never leaves a shorter one blank.
  const first = Math.min(
    Math.max(0, Math.floor(scrollTop / rowHeight) - OVERSCAN),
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

  // A row moved to by key is focused once it is mounted.
  useEffect(() => {
    if (focusAt === null) return;
    const row = scroller.current?.querySelector<HTMLElement>(
      `[data-index="${focusAt}"] [data-vrow]`,
    );
    if (row !== null && row !== undefined) {
      row.focus();
      setFocusAt(null);
    }
  });

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (!["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) return;
    const at = (event.target as HTMLElement).closest<HTMLElement>("[data-index]");
    if (at === null) return;
    const next =
      event.key === "Home"
        ? 0
        : event.key === "End"
          ? items.length - 1
          : Number(at.dataset.index) + (event.key === "ArrowDown" ? 1 : -1);
    event.stopPropagation();
    if (next < 0 || next >= items.length) return;
    event.preventDefault();
    const el = scroller.current;
    if (el !== null) {
      const top = next * rowHeight;
      if (top < el.scrollTop) el.scrollTop = top;
      else if (top + rowHeight > el.scrollTop + viewport) el.scrollTop = top + rowHeight - viewport;
      setScrollTop(el.scrollTop);
    }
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
        if (!props.face) return;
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
        style={{ height: items.length * rowHeight }}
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
              style={{ height: rowHeight, transform: `translateY(${index * rowHeight}px)` }}
            >
              {renderRow(item, index)}
            </li>
          );
        })}
      </ul>
    </div>
  );
}
