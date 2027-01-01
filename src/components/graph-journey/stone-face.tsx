/**
 * What the river's two large stones are made of — the current one (`river-stone-face.tsx`) and the
 * search's (`search-stone.tsx`): the cut-out, the list that scrolls inside the rock, and a row.
 */
import {
  ArrowRight,
  ArrowUpRight,
  ChevronDown,
  ChevronUp,
  FolderOpen,
  Globe,
  Link2,
} from "lucide-react";
import {
  type ElementType,
  type MouseEvent,
  type ReactElement,
  type ReactNode,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { pageFileType } from "@/components/keeperbook/river/page-mark";
import { cn } from "@/lib/utils";
import { VIEWER_ICON } from "@/lib/viewers/icons";
import { extensionOf, FILE_FORMATS, UNKNOWN_ENTRY } from "@/lib/viewers/registry";
import { artSources } from "./art";
import { variantsLine } from "./layout";
import { type Rows, rowsOf, VirtualList } from "./virtual-list";

const IMAGE_EXTS = new Set(["png", "jpg", "jpeg", "webp", "gif", "avif", "bmp", "heic", "heif"]);
const VIDEO_EXTS = new Set(["mp4", "webm", "mov", "m4v", "mkv", "ogv"]);
const AUDIO_EXTS = new Set(["mp3", "wav", "ogg", "m4a", "flac", "aac", "opus"]);

/**
 * The index hint wins over the display title. A missing extension has no known format. What stands for
 * something outside keeper is no file, whatever its title ends with: `source` is its locator's kind.
 */
export function fileType(thing: {
  title: string;
  collection: boolean;
  extension?: string | null;
  source?: string;
}): { Icon: ElementType; tone: string; badge: string | ReactElement | null; title?: string } {
  if (thing.collection) return { Icon: FolderOpen, tone: "collection", badge: null };
  const page = thing.source === undefined ? pageFileType(thing.title, thing.extension) : null;
  if (page !== null) return page;
  if (thing.source !== undefined)
    return { Icon: thing.source === "https" ? Globe : Link2, tone: "source", badge: null };
  const ext = thing.extension?.replace(/^\./, "").toLowerCase() || extensionOf(thing.title);
  const format = ext === null ? UNKNOWN_ENTRY : (FILE_FORMATS.get(ext) ?? UNKNOWN_ENTRY);
  const media =
    ext === null
      ? null
      : IMAGE_EXTS.has(ext)
        ? "image"
        : AUDIO_EXTS.has(ext)
          ? "audio"
          : VIDEO_EXTS.has(ext)
            ? "video"
            : null;
  const Icon = media === null ? VIEWER_ICON[format.icon] : VIEWER_ICON[`file-${media}`];
  const known = Boolean(thing.extension) || format !== UNKNOWN_ENTRY || media !== null;
  const badge = known && ext !== null && /^[a-z0-9]{1,8}$/.test(ext) ? ext.toUpperCase() : null;
  return { Icon, tone: media ?? format.format, badge };
}

/** The rock itself. */
export function Boulder({ cutout }: { cutout: string }) {
  const sources = artSources(cutout);
  if (sources === null) return null;
  return (
    <picture className="journey-expanded-boulder" aria-hidden>
      {sources.avif !== "" && <source type="image/avif" srcSet={sources.avif} sizes="44vw" />}
      <source type="image/webp" srcSet={sources.webp} sizes="44vw" />
      <img src={sources.fallback} alt="" decoding="async" draggable={false} />
    </picture>
  );
}

/** The least height a finger presses well. */
export const TOUCH = 44;

/** Rows of one height: a share of the stone's width, within two bounds. */
export interface Pitch {
  share: number;
  least: number;
  most: number;
  /** Pressed with a finger: no row is squeezed under `least` for one more. */
  touch?: boolean;
}

export interface FaceListProps<T> {
  /** Ordinary entries on the wide writing stone use a fixed line height. */
  reading?: boolean;
  items: readonly T[];
  /** How many there are, loaded or not. */
  total: number;
  /** Another page can be read. */
  more: boolean;
  /** The last page could not be read: asking for more reads it again. */
  failed: boolean;
  label: string;
  idOf(item: T): string;
  /** Rows of one height, or each as tall as what is in it, guessed until it is drawn. */
  pitch: Pitch | ((item: T) => number);
  startAt: number;
  onTop(top: number): void;
  onMore(): void;
  onRetry(): void;
  /** The control under the list: what it says when there is more, and at the end. */
  pager: { next: string; first: string } | null;
  /** A row to bring into view and focus, once it is loaded. */
  reveal?: string | null;
  restore?: boolean;
  onRevealed?(): void;
  onLeaveTop?(): void;
  /** The rows moved: whatever hangs on them is measured again. */
  measure(): void;
  renderRow(item: T): ReactNode;
}

function fixedLayout(
  wanted: Pitch,
  reading: boolean | undefined,
  width: number,
  height: number,
): { usable: number; visible: number; pitch: number } {
  const usable = Math.max(0, height - 20);
  const snug = reading || wanted.touch === true;
  const ideal = Math.max(wanted.least, Math.min(wanted.most, width * wanted.share));
  // At its reading size the stone never squeezes a row: it lists as many as fit whole and shares
  // what is left among them, since a row's height left over would be a row the person does not see.
  const visible = Math.max(1, snug ? Math.floor(usable / ideal) : Math.round(usable / ideal));
  const pitch =
    height === 0
      ? ideal
      : Math.max(
          32,
          Math.min(reading ? Math.max(40, ideal) : Number.POSITIVE_INFINITY, usable / visible),
        );
  return { usable, visible, pitch };
}

function seenRange(
  top: number,
  own: boolean,
  pitch: number,
  visible: number,
  usable: number,
  rows: Rows,
  count: number,
): { from: number; to: number } {
  if (!own) {
    const from = Math.min(count, 1 + Math.round(top / Math.max(1, pitch)));
    return { from, to: Math.min(count, from + visible - 1) };
  }
  const cut = rows.at(top);
  const first = rows.top(cut) < top - 1 ? cut + 1 : cut;
  const end = rows.at(top + usable);
  const last = rows.top(end + 1) > top + usable + 1 ? end - 1 : end;
  return { from: Math.min(count, first + 1), to: Math.max(first + 1, last + 1) };
}

/** Fit whole rows inside the two 10px insets. Fades and thumb track only the loaded range. */
export function FaceList<T>(props: FaceListProps<T>) {
  const { items, total, more, label, idOf, pitch: wanted, reading, onTop, measure } = props;
  const { reveal = null, onRevealed, onMore } = props;
  const scroller = useRef<HTMLDivElement>(null);
  const thumbRef = useRef<HTMLDivElement>(null);
  const topRef = useRef(props.startAt);
  const widthRef = useRef(0);
  const [metrics, setMetrics] = useState({
    height: 0,
    width: 0,
    extent: 0,
    above: false,
    below: false,
    from: 1,
    to: 1,
  });
  const [sizes, setSizes] = useState<ReadonlyMap<string, number>>(new Map());
  const { height, width, extent, above, below } = metrics;
  const own = typeof wanted === "function";
  const { usable, visible, pitch } = own
    ? { usable: Math.max(0, height - 20), visible: 0, pitch: 0 }
    : fixedLayout(wanted, reading, width, height);
  const heights = useMemo(
    () => (own ? items.map((item) => sizes.get(idOf(item)) ?? wanted(item)) : pitch),
    [own, items, sizes, idOf, wanted, pitch],
  );
  const rows = useMemo(() => rowsOf(heights, items.length), [heights, items.length]);
  const layoutRef = useRef({ wanted, reading, rows, count: items.length });
  layoutRef.current = { wanted, reading, rows, count: items.length };

  const onPosition = useCallback(
    (layoutChanged = true) => {
      const el = scroller.current;
      if (el === null) return;
      if (own && layoutChanged) {
        const drawn = [...el.querySelectorAll<HTMLElement>("[data-index]")].flatMap((row) => {
          const item = items[Number(row.dataset.index)];
          // Without a layout a row has no height: the guess stands.
          return item === undefined || row.offsetHeight === 0
            ? []
            : [[idOf(item), row.offsetHeight] as const];
        });
        setSizes((held) =>
          drawn.every(([id, size]) => held.get(id) === size) ? held : new Map([...held, ...drawn]),
        );
      }
      const nextTop = el.scrollTop;
      topRef.current = nextTop;
      const nextHeight = el.clientHeight;
      const nextExtent = el.scrollHeight;
      if (layoutChanged || widthRef.current === 0) {
        widthRef.current = el.closest<HTMLElement>(".journey-stone")?.clientWidth ?? 0;
      }
      const nextWidth = widthRef.current;
      const nextMax = Math.max(0, nextExtent - nextHeight);
      const nextUsable = Math.max(0, nextHeight - 20);
      const nextThumb = Math.min(
        nextUsable,
        Math.max(25, (nextUsable * nextHeight) / Math.max(1, nextExtent)),
      );
      if (thumbRef.current !== null && nextMax > 1) {
        thumbRef.current.style.transform = `translateY(${((nextUsable - nextThumb) * nextTop) / nextMax}px)`;
      }
      const cur = layoutRef.current;
      const curOwn = typeof cur.wanted === "function";
      const nextFixed =
        typeof cur.wanted === "function"
          ? null
          : fixedLayout(cur.wanted, cur.reading, nextWidth, nextHeight);
      const nextSeen = seenRange(
        nextTop,
        curOwn,
        nextFixed?.pitch ?? 0,
        nextFixed?.visible ?? 0,
        nextUsable,
        cur.rows,
        cur.count,
      );
      const next = {
        height: nextHeight,
        width: nextWidth,
        extent: nextExtent,
        above: nextTop > 1,
        below: nextTop < nextMax - 1,
        from: nextSeen.from,
        to: nextSeen.to,
      };
      setMetrics((prev) =>
        next.height === prev.height &&
        next.width === prev.width &&
        next.extent === prev.extent &&
        next.above === prev.above &&
        next.below === prev.below &&
        next.from === prev.from &&
        next.to === prev.to
          ? prev
          : next,
      );
      onTop(nextTop);
      measure();
    },
    [own, items, idOf, onTop, measure],
  );
  useLayoutEffect(() => {
    if (!scroller.current || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(() => onPosition(true));
    observer.observe(scroller.current);
    return () => observer.disconnect();
  }, [onPosition]);

  // A row to show may be on a page not read yet: read on until it is there, or there is no more.
  const wantedAt = reveal === null ? -1 : items.findIndex((item) => idOf(item) === reveal);
  // biome-ignore lint/correctness/useExhaustiveDependencies: each page read may hold it.
  useEffect(() => {
    if (reveal === null || wantedAt >= 0) return;
    if (more) onMore();
    else onRevealed?.();
  }, [reveal, wantedAt, items.length, more]);

  const max = Math.max(0, extent - height);
  const onward = below || more;
  const thumb = Math.min(usable, Math.max(25, (usable * height) / Math.max(1, extent)));
  const seen = {
    from: Math.min(items.length, metrics.from),
    to: Math.min(items.length, metrics.to),
  };
  const face = useMemo(
    () => ({ scroller, initialScrollTop: props.startAt, onPosition }),
    [props.startAt, onPosition],
  );
  const grab = useRef(0);
  const drag = (clientY: number, track: HTMLElement) => {
    const el = scroller.current;
    if (el)
      el.scrollTop =
        (max * (clientY - track.getBoundingClientRect().top - grab.current)) /
        Math.max(1, usable - thumb);
  };
  return (
    <>
      <div
        className={cn(
          "journey-face-list",
          props.reading && "writing-list",
          above && "journey-fade-above",
          below && "journey-fade-below",
        )}
      >
        <VirtualList
          items={items}
          total={total}
          label={label}
          rowHeight={heights}
          keyOf={idOf}
          onNearEnd={onMore}
          onLeaveTop={props.onLeaveTop}
          restore={props.restore}
          reveal={wantedAt}
          onRevealed={onRevealed}
          hasMore={more}
          face={face}
          renderRow={props.renderRow}
        />
        {max > 1 && (
          <div
            className="journey-face-track"
            aria-hidden
            onPointerDown={(event) => {
              if (event.button !== 0) return;
              event.preventDefault();
              const track = event.currentTarget;
              grab.current =
                event.target === track
                  ? thumb / 2
                  : event.clientY - (event.target as HTMLElement).getBoundingClientRect().top;
              track.setPointerCapture(event.pointerId);
              drag(event.clientY, track);
            }}
            onPointerMove={(event) => {
              if (event.currentTarget.hasPointerCapture(event.pointerId))
                drag(event.clientY, event.currentTarget);
            }}
          >
            <div
              ref={thumbRef}
              className="journey-face-thumb"
              style={{
                height: thumb,
                transform: `translateY(${((usable - thumb) * topRef.current) / max}px)`,
              }}
            />
          </div>
        )}
      </div>
      {props.pager !== null && items.length > 0 && (height === 0 || max > 1 || more) && (
        <button
          type="button"
          className="journey-face-more"
          title={onward ? props.pager.next : props.pager.first}
          onClick={() => {
            const el = scroller.current;
            if (!below && more) {
              if (props.failed) props.onRetry();
              else onMore();
            } else if (el) {
              el.scrollTop = !below
                ? 0
                : own
                  ? rows.top(seen.to)
                  : topRef.current + visible * pitch;
            }
          }}
        >
          {seen.from}–{seen.to} of {total}{" "}
          {onward ? (
            <ChevronDown className="size-3.5" aria-hidden />
          ) : (
            <ChevronUp className="size-3.5" aria-hidden />
          )}
        </button>
      )}
    </>
  );
}

export interface FaceRowProps {
  /** The row's own id, and the stone's it is a row of: what the map's keys and edges find it by. */
  id: string;
  of: string;
  tone: string;
  selected: boolean;
  className?: string;
  /** The ids of what names the row and of what more it says, when its text is long. */
  labelledBy?: string;
  describedBy?: string;
  onPick(): void;
  /** A double click. */
  onOpen?(): void;
  onContextMenu?(event: MouseEvent<HTMLElement>): void;
  /** The files that are variants of this one, which stand under it: their number opens them (D-90). */
  variants?: { count: number; of: string; open(button: HTMLButtonElement): void };
  links?: ReactNode;
  /** The arrow at the row's end. */
  action: { enter: boolean; label: string; title: string; run(): void } | null;
  children: ReactNode;
}

/** A row on a large stone: it is picked by a press, and an arrow at its end opens it. */
export function FaceRow(props: FaceRowProps) {
  const { selected, action } = props;
  const Arrow = action?.enter ? ArrowRight : ArrowUpRight;
  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: the row delegates context menus for both focusable controls.
    <div
      className={cn("journey-face-row", props.className, selected && "journey-face-row-selected")}
      data-tone={props.tone}
      onContextMenu={(event) => {
        event.stopPropagation();
        props.onContextMenu?.(event);
      }}
    >
      {/* biome-ignore lint/a11y/useSemanticElements: row link matches stone.tsx accessibility pattern */}
      <button
        type="button"
        role="link"
        data-vrow
        className="journey-face-pick"
        data-row={props.id}
        data-row-of={props.of}
        aria-current={selected ? "true" : undefined}
        aria-labelledby={props.labelledBy}
        aria-describedby={props.describedBy}
        onClick={(event) => {
          event.stopPropagation();
          props.onPick();
        }}
        onDoubleClick={(event) => {
          event.stopPropagation();
          props.onOpen?.();
        }}
      >
        {props.children}
      </button>
      {props.variants !== undefined && (
        <button
          type="button"
          className="journey-face-variants"
          data-ask-node={props.id}
          data-ask-title={props.variants.of}
          aria-haspopup="menu"
          aria-label={`${variantsLine(props.variants.count)} of ${props.variants.of}`}
          onClick={(event) => {
            event.stopPropagation();
            props.variants?.open(event.currentTarget);
          }}
        >
          {variantsLine(props.variants.count)}
        </button>
      )}
      {props.links}
      {action !== null && (
        <button
          type="button"
          className="journey-face-detach"
          aria-label={action.label}
          title={action.title}
          onClick={(event) => {
            event.stopPropagation();
            action.run();
          }}
        >
          <Arrow className="size-4" aria-hidden />
        </button>
      )}
    </div>
  );
}
