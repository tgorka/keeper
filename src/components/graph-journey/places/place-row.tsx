/**
 * What stands on a feature's stone (epic-journey-places, E06-REQ-10, E06-REQ-12): its rows in the
 * river's windowed list, and the acts of a row or of the stone.
 *
 * A click selects a row; Enter, a double click and its arrow open it. One that {@link PlaceRow.opens} is
 * opened by the click itself, and by a double click once. A row's acts come over its words
 * under the pointer, so a press there is the row's until the pointer went to an act ({@link useAim});
 * those that stay in sight ({@link PlaceRow.actsStay}) are pressed as any button.
 * An act is pressed once until it is settled, and what it refused is one sentence for the stone to say.
 */

import { ArrowRight, LoaderCircle } from "lucide-react";
import {
  type MouseEvent,
  type PointerEvent,
  type RefObject,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { toast } from "sonner";
import type { DomainVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { syncErrorMessage } from "@/lib/stores/sync";
import { cn } from "@/lib/utils";
import { DriveMark } from "../drive-marks";
import { TOUCH } from "../stone-face";
import { VirtualList } from "../virtual-list";
import type { PlaceAct, PlaceRow, PlaceTarget } from "./contract";
import { PlaceGlyph } from "./icons";

// ── Time ─────────────────────────────────────────────────────────────────────────────────────

const MINUTE = 60_000;
const HOUR = 60 * MINUTE;
/** The latest moment a `Date` can hold. A time past it is nobody's, and formatting it throws. */
const MOST_MS = 8.64e15;
const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

const midnight = (ms: number) => {
  const day = new Date(ms);
  return new Date(day.getFullYear(), day.getMonth(), day.getDate()).getTime();
};

/**
 * How long ago `ms` was, as short as it can be said: `now`, `2 min`, `3 h`, `yesterday`, `4 days`,
 * then the date. Half a day back is still hours, so the evening is not `yesterday` at one at night.
 * A clock that runs ahead is `now`; what is no time at all says nothing.
 */
export function shortAge(ms: number | null | undefined, now: number): string | null {
  if (ms == null || !Number.isFinite(ms) || ms <= 0 || ms > MOST_MS) return null;
  const past = now - ms;
  if (past < MINUTE) return "now";
  if (past < HOUR) return `${Math.floor(past / MINUTE)} min`;
  // Rounded: a day of 23 or 25 hours is one day.
  const days = Math.round((midnight(now) - midnight(ms)) / (24 * HOUR));
  if (days === 0 || past < 12 * HOUR) return `${Math.floor(past / HOUR)} h`;
  if (days === 1) return "yesterday";
  if (days < 7) return `${days} days`;
  const at = new Date(ms);
  const date = `${at.getDate()} ${MONTHS[at.getMonth()]}`;
  return at.getFullYear() === new Date(now).getFullYear() ? date : `${date} ${at.getFullYear()}`;
}

/** The time in the reader's own words, whole. */
const wholeTime = (ms: number) =>
  new Intl.DateTimeFormat(undefined, { dateStyle: "full", timeStyle: "short" }).format(ms);

/** Now, read again every `everyMs`; `null` asks for no more than the first reading. */
export function useNow(everyMs: number | null): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (everyMs === null) return;
    setNow(Date.now());
    const timer = setInterval(() => setNow(Date.now()), everyMs);
    return () => clearInterval(timer);
  }, [everyMs]);
  return now;
}

// ── Acts ─────────────────────────────────────────────────────────────────────────────────────

export interface Acts {
  /** The acts on their way, by key. */
  running: ReadonlySet<string>;
  /** Why the last one did nothing; `at` tells two equal refusals apart. */
  refusal: { text: string; at: number } | null;
  /** The key of the act that ran last: the one a question that opens now comes from. */
  last: RefObject<string | null>;
  press(key: string, act: PlaceAct): void;
  /** Say why something cannot be done or chosen. */
  refuse(sentence: string): void;
}

const NONE: ReadonlySet<string> = new Set();

/** The acts of one stone: each runs once at a time, and the stone says what one refused. */
export function useActs(): Acts {
  const pressed = useRef(new Set<string>());
  const last = useRef<string | null>(null);
  const [running, setRunning] = useState(NONE);
  const [refusal, setRefusal] = useState<Acts["refusal"]>(null);
  const here = useRef(true);
  useEffect(() => {
    here.current = true;
    return () => {
      here.current = false;
    };
  }, []);
  const refuse = useCallback((text: string) => {
    // The stone was left meanwhile: it is said all the same.
    if (!here.current) toast.message(text);
    else setRefusal((last) => ({ text, at: (last?.at ?? 0) + 1 }));
  }, []);
  const press = useCallback(
    (key: string, act: PlaceAct) => {
      // Asked of the set, not of what is drawn: a second press can come before the first is.
      if (pressed.current.has(key)) return;
      if (act.off) {
        refuse(act.off);
        return;
      }
      const settle = (sentence: string | null | undefined) => {
        pressed.current.delete(key);
        setRunning(new Set(pressed.current));
        if (sentence) refuse(sentence);
      };
      last.current = key;
      pressed.current.add(key);
      setRunning(new Set(pressed.current));
      setRefusal(null);
      (async () => act.run())().then(settle, (raw: unknown) => {
        logFailure("river.place-act")(raw);
        settle(syncErrorMessage(raw, `“${act.label}” did not work. Try again.`));
      });
    },
    [refuse],
  );
  return { running, refusal, last, press, refuse };
}

export interface ActButtonProps {
  act: PlaceAct;
  /** Its own among the acts of the stone: two rows may both offer `see`. */
  id: string;
  acts: Acts;
  /** The id of what it acts on, when several of its name stand on the stone. */
  of?: string;
  className?: string;
  /** When `act.target` is set, navigate through the map instead of calling `act.run()`. */
  onTarget?: (target: PlaceTarget) => void;
  /** Called right before navigating via `act.target`, so Back returns to the row. */
  onBeforeTarget?: () => void;
}

/**
 * An act that cannot be pressed keeps its place in the tab order (`aria-disabled`), so its reason
 * is heard where it is met; pressing it says the reason on the stone.
 */
export function ActButton({
  act,
  id,
  acts,
  of,
  className,
  onTarget,
  onBeforeTarget,
}: ActButtonProps) {
  const reason = useId();
  const running = acts.running.has(id);
  const off = act.off || null;
  return (
    <>
      <button
        type="button"
        className={cn("place-stone-act", act.main && "place-stone-act-main", className)}
        data-act={id}
        aria-busy={running || undefined}
        aria-disabled={running || off !== null || undefined}
        aria-describedby={cn(of, off !== null && reason) || undefined}
        title={off ?? act.label}
        onClick={(event) => {
          event.stopPropagation();
          if (off === null && act.target !== undefined && onTarget !== undefined) {
            onBeforeTarget?.();
            onTarget(act.target);
            return;
          }
          acts.press(id, act);
        }}
        onDoubleClick={(event) => event.stopPropagation()}
      >
        {running ? (
          <LoaderCircle className="place-stone-act-icon place-stone-act-spinner" aria-hidden />
        ) : (
          act.icon !== undefined && <PlaceGlyph icon={act.icon} className="place-stone-act-icon" />
        )}
        <span className="place-stone-act-label">{act.label}</span>
        {running && <span className="sr-only">, working</span>}
      </button>
      {off !== null && (
        <span id={reason} hidden>
          {off}
        </span>
      )}
    </>
  );
}

/** How long the acts of a row are in sight before a press is one's. */
const STAYED_MS = 300;
/** How far the pointer goes from where it was as the acts were drawn, to have gone to one. */
const WENT_PX = 8;
/** Longer than the second press of a double click takes to come. */
const TWICE_MS = 500;

/**
 * One click opened something: the second of a double click lands on whatever stands there by then, a row of
 * the stone that came, and is no press of it. By the browser's own count, not a clock: a new press is its
 * first again, however slow the map was meanwhile.
 */
function ignoreSecond(): void {
  const hear = (event: globalThis.MouseEvent) => {
    if (event.detail < 2) {
      window.removeEventListener("click", hear, true);
      window.removeEventListener("dblclick", hear, true);
      return;
    }
    event.preventDefault();
    event.stopPropagation();
  };
  window.addEventListener("click", hear, true);
  window.addEventListener("dblclick", hear, true);
}

/** The longest a page is behind the hand. */
const BEHIND_MOST_MS = 5_000;

/** When the hand made a press, by the page's clock: a time of another clock's says nothing, and it is now. */
function madeAt(timeStamp: number): number {
  const now = performance.now();
  return timeStamp <= now && now - timeStamp <= BEHIND_MOST_MS ? timeStamp : now;
}

/**
 * Whose a press over a row's acts is. They are drawn over the row's words once the pointer is on it, so
 * a press meant for the row can land on one: it is an act's only when they had been in sight a moment and
 * the pointer had moved since they came. Any other the row takes, as on its words, and so it does the second
 * of a double click. It is not lost for good: with the pointer still there the next press is the act's. The
 * keyboard, a finger and a pen that does not hover find the acts where they are, and press them as ever.
 *
 * A press counts from when the hand made it (`timeStamp`), and the acts from when they are drawn: a busy
 * map hears a press several hundred milliseconds late, and nobody aimed at what was not there yet.
 */
function useAim(take: (row: HTMLElement, event: MouseEvent) => void) {
  /** Since when they are in sight under this pointer: a row that scrolls under it shows them just as new. */
  const shownMs = useRef(Number.POSITIVE_INFINITY);
  /**
   * Where the pointer was as the acts came to be drawn, or as the row took a press of it; `null` once it
   * went from there, and when they were drawn before it came, for the focus in the row.
   */
  const from = useRef<{ x: number; y: number } | null>(null);
  /** The row's last press, whose second may come yet. */
  const first = useRef<{ x: number; y: number; atMs: number } | null>(null);
  /** The act the next press is for, from `sinceMs` on, though the pointer rests. */
  const next = useRef<{ act: Element; sinceMs: number } | null>(null);
  /** The pointer was over the row before it pressed: a mouse is always, a pen when it hovers. */
  const hovers = useRef(false);
  const rows = useRef(false);
  const taken = (event: MouseEvent<HTMLElement>) => {
    // A key's press has no count.
    if (!rows.current || event.detail === 0) return;
    event.stopPropagation();
    const row = event.currentTarget.closest<HTMLElement>(".place-row");
    if (row !== null) take(row, event);
  };
  const far = ({ clientX, clientY }: PointerEvent, { x, y }: { x: number; y: number }) =>
    Math.hypot(clientX - x, clientY - y) >= WENT_PX;
  const went = (event: PointerEvent) => from.current === null || far(event, from.current);
  /** From `sinceMs` on a press on `act` is its own. */
  const give = (act: Element, sinceMs: number) => {
    next.current = { act, sinceMs };
  };
  return {
    give,
    row: {
      onPointerEnter: ({ currentTarget, clientX: x, clientY: y }: PointerEvent) => {
        shownMs.current = performance.now();
        from.current = currentTarget.contains(document.activeElement) ? null : { x, y };
        first.current = null;
        next.current = null;
        hovers.current = false;
      },
      onPointerMove: (event: PointerEvent) => {
        if (event.buttons === 0) hovers.current = true;
        // Also when it comes back to the very place it was pressed at.
        if (went(event)) from.current = null;
      },
      onPointerDown: ({ target, clientX: x, clientY: y, timeStamp }: PointerEvent) => {
        const atMs = madeAt(timeStamp);
        // On the words, too: the second of a double click may land beside them, on an act.
        const act = (target as Element).closest("[data-act]");
        if (act === null || rows.current) first.current = { x, y, atMs };
      },
    },
    acts: {
      onPointerDownCapture: (event: PointerEvent) => {
        const { pointerType, target, clientX: x, clientY: y } = event;
        const now = madeAt(event.timeStamp);
        const act = (target as Element).closest("[data-act]");
        const before = first.current;
        const second = before !== null && now - before.atMs < TWICE_MS && !far(event, before);
        const its = next.current?.act === act ? next.current : null;
        const aimed = went(event);
        const acts =
          act !== null &&
          !second &&
          ((aimed && now - shownMs.current >= STAYED_MS) || (its !== null && now >= its.sinceMs));
        const over = pointerType === "mouse" || (pointerType === "pen" && hovers.current);
        rows.current = over && !acts;
        if (!rows.current) return;
        from.current = { x, y };
        next.current = null;
        if (act !== null && (aimed || its !== null)) give(act, now + TWICE_MS);
      },
      onMouseDownCapture: (event: MouseEvent) => {
        // The act does not get the focus: the next key is the row's as well.
        if (rows.current) event.preventDefault();
      },
      onClickCapture: taken,
      onDoubleClickCapture: taken,
    },
  };
}

// ── Scrolling ────────────────────────────────────────────────────────────────────────────────

export interface Scrolled {
  height: number;
  above: boolean;
  below: boolean;
}

const STILL: Scrolled = { height: 0, above: false, below: false };

/** Whether `el` fades above or below and how tall it is; only discrete edge/size changes re-render. */
export function useScrolled(el: RefObject<HTMLElement | null>): [Scrolled, () => void] {
  const [at, setAt] = useState(STILL);
  const read = useCallback(() => {
    if (el.current === null) return;
    const { scrollTop: top, clientHeight: height, scrollHeight: extent } = el.current;
    const above = top > 1;
    const below = top < extent - height - 1;
    setAt((last) =>
      last.height === height && last.above === above && last.below === below
        ? last
        : { height, above, below },
    );
  }, [el]);
  useLayoutEffect(() => {
    read();
    if (el.current === null || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(read);
    observer.observe(el.current);
    return () => observer.disconnect();
  }, [el, read]);
  return [at, read];
}

/** The classes that let what is cut above and below fade out. */
export const fades = ({ above, below }: Scrolled) =>
  cn(above && "journey-fade-above", below && "journey-fade-below");

// ── Rows ─────────────────────────────────────────────────────────────────────────────────────

/** The insets of a list on the rock, above its first row and under its last, together. */
const INSETS = 20;
/** How long after it stands a stone may still be finding its size: its fonts, its neighbours. */
const LAYING_OUT_MS = 500;
/**
 * Details as short as these stand beside the title, one line a row. Beside it a detail is never cut,
 * so it may take no more than about half of what a stone `width` wide leaves for words.
 */
const shortDetail = (width: number) => Math.min(24, width * 0.04);

const within = (least: number, value: number, most: number) =>
  Math.round(Math.max(least, Math.min(most, value)));

/** A stone's rows are alike: one line each when every detail is short for its width, else two. */
export const rowLines = (rows: readonly PlaceRow[], width: number): 1 | 2 =>
  rows.some((row) => (row.detail?.length ?? 0) > shortDetail(width)) ? 2 : 1;

/** On a stone narrower than this a row has no room for a word of what can be done with it. */
const NARROW = 260;

/** A row's height, in whole pixels, on a stone `width` wide. */
export const rowHeight = (lines: 1 | 2, width: number, touch = false) =>
  lines === 2 ? within(46, width * 0.105, 64) : within(touch ? TOUCH : 38, width * 0.068, 46);

export interface PlaceRowsProps {
  label: string;
  /** The folder's stone they stand on, when it is not the feature's own: the map's keys find them by it. */
  of?: string;
  rows: readonly PlaceRow[];
  /** The stone's width: what a row's height follows. */
  width: number;
  /** Pressed with a finger: no row is lower than {@link TOUCH}. */
  touch?: boolean;
  /** The row the person came back to, until something else is chosen. */
  returnedTo: string | null;
  selected: string | null;
  /** Row id to bring into view and focus, even past the first virtualized window. */
  reveal?: string | null;
  onRevealed?: () => void;
  /** Where the list opens, in pixels: read as it comes to stand. */
  openAt: number;
  /** Where it is scrolled to now, each time that changes. */
  onTop(top: number): void;
  acts: Acts;
  driveOf(at: { domain: string; server?: string | null }): DomainVm | undefined;
  onSelect(id: string): void;
  onTarget(target: PlaceTarget): void;
}

/** A feature's rows: as tall as they need, then whole rows that scroll inside the stone. */
export function PlaceRows({
  label,
  rows,
  width,
  touch = false,
  returnedTo,
  selected,
  reveal = null,
  onRevealed,
  openAt,
  onTop,
  ...row
}: PlaceRowsProps) {
  const scroller = useRef<HTMLDivElement>(null);
  const startAt = useRef(openAt);
  const [view, read] = useScrolled(scroller);
  const now = useNow(rows.some((r) => r.atMs != null) ? MINUTE / 2 : null);
  const lines = rowLines(rows, width);
  const ideal = rowHeight(lines, width, touch);
  const whole = rows.length * ideal + INSETS;
  const usable = Math.max(0, view.height - INSETS);
  const count = touch ? Math.floor(usable / ideal) : Math.round(usable / ideal);
  // No row is cut in half at rest: as many as fit, each a little taller or lower, in whole pixels
  // under what there is, or all of them would still leave something to scroll.
  const pitch =
    view.height === 0 || whole <= view.height
      ? ideal
      : Math.max(touch ? ideal : 32, Math.floor((usable - 0.5) / Math.max(1, count)));

  // The list opens where it was, or else on the row the person came back to when that is not in
  // sight there; and it keeps its first row in place whenever the rows grow or shrink, as their
  // height follows the stone's. While the stone is still being laid out the opening is done again:
  // a place in pixels is right only at the height the rows come to have.
  const settled = useRef<{
    pitch: number;
    height: number;
    first: number;
    top: number;
    opened: number;
  } | null>(null);
  const pitchRef = useRef(pitch);
  pitchRef.current = pitch;
  const onTopRef = useRef(onTop);
  onTopRef.current = onTop;
  const onPosition = useCallback(() => {
    read();
    const el = scroller.current;
    if (el === null) return;
    const top = el.scrollTop;
    // Preserve the prior anchor across a resize/pitch transition until the layout effect below
    // restores `last.first * pitch`; otherwise the child VirtualList's effect sees a browser-clamped
    // scrollTop with the old pitch and adjusts twice.
    if (
      settled.current !== null &&
      settled.current.pitch === pitchRef.current &&
      el.clientHeight === settled.current.height
    ) {
      settled.current = {
        ...settled.current,
        first: settled.current.pitch > 0 ? top / settled.current.pitch : settled.current.first,
        top,
      };
      onTopRef.current(Math.round(top));
    }
  }, [read]);

  useLayoutEffect(() => {
    const el = scroller.current;
    if (el === null || view.height === 0) return;
    const last = settled.current;
    // Under a row's height it is the list itself, coming to rest on a whole row.
    const untouched = last === null || Math.abs(el.scrollTop - last.top) < last.pitch;
    const opened = last?.opened ?? performance.now();
    if (last?.pitch !== pitch) {
      if (untouched && performance.now() - opened < LAYING_OUT_MS) {
        const top = startAt.current;
        const back = rows.findIndex((r) => r.id === returnedTo) * pitch;
        const above = Math.floor((usable / pitch - 1) / 2) * pitch;
        el.scrollTop =
          back < 0 || (back >= top && back + pitch <= top + usable) ? top : back - above;
      } else if (last !== null) {
        el.scrollTop = last.first * pitch;
      }
      read();
    }
    const top = el.scrollTop;
    settled.current = { pitch, height: view.height, first: top / pitch, top, opened };
    onTopRef.current(Math.round(top));
  }, [view.height, rows, returnedTo, usable, pitch, read]);

  const face = useMemo(
    () => ({ scroller, initialScrollTop: startAt.current, onPosition }),
    [onPosition],
  );
  const icons = rows.some((r) => r.icon !== undefined);
  const revealIndex = reveal === null ? -1 : rows.findIndex((r) => r.id === reveal);
  return (
    <div
      className={cn("journey-face-list place-rows", fades(view))}
      data-lines={lines}
      data-narrow={width < NARROW ? "" : undefined}
      style={{
        flexBasis: whole,
        minHeight: row.of === undefined ? Math.min(whole, 2 * ideal + INSETS) : 0,
      }}
    >
      <VirtualList
        items={rows}
        total={rows.length}
        rowHeight={pitch}
        label={label}
        keyOf={(r) => r.id}
        face={face}
        reveal={revealIndex}
        restore={returnedTo != null && returnedTo === reveal}
        onRevealed={onRevealed}
        renderRow={(r) => (
          <Row
            {...row}
            row={r}
            now={now}
            icons={icons}
            selected={r.id === selected}
            returned={r.id === returnedTo}
          />
        )}
      />
    </div>
  );
}

interface RowProps
  extends Pick<PlaceRowsProps, "acts" | "driveOf" | "of" | "onSelect" | "onTarget"> {
  row: PlaceRow;
  now: number;
  /** Some row has an icon: one without keeps the room for it. */
  icons: boolean;
  selected: boolean;
  returned: boolean;
}

function Row({
  row,
  now,
  icons,
  selected,
  returned,
  acts,
  driveOf,
  of,
  onSelect,
  onTarget,
}: RowProps) {
  const end = useId();
  const name = useId();
  const whose = useId();
  const { target } = row;
  const drive = row.drive == null ? undefined : driveOf(row.drive);
  const named = row.namesDrive ? row.drive?.domain : undefined;
  const age = shortAge(row.atMs, now);
  const select = () => onSelect(row.id);
  // The row a person leaves through is the one they come back to: it is chosen before it opens.
  const open = () => {
    select();
    if (target !== undefined) onTarget(target);
  };
  const own = (does?: (event: MouseEvent) => void) => (event: MouseEvent) => {
    event.stopPropagation();
    does?.(event);
  };
  /** What a click on it does, and the double click that comes after two. */
  const press = (event: MouseEvent) => {
    const twice = event.type === "dblclick";
    if (!row.opens) {
      if (twice) open();
      else select();
    } else if (!twice) {
      ignoreSecond();
      open();
    }
  };
  const late = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const cancelLate = () => {
    clearTimeout(late.current);
    late.current = undefined;
  };
  useEffect(() => () => clearTimeout(late.current), []);
  const aim = useAim((el, event) => {
    el.querySelector<HTMLElement>("[data-place-row]")?.focus();
    press(event);
    cancelLate();
    // Chosen already, a press of the row changes nothing: said, and the act is what the next one is for.
    const on = (event.target as Element).closest("[data-act]");
    const act = row.acts?.find(({ id }) => `${row.id}/${id}` === on?.getAttribute("data-act"));
    if (!selected || row.opens || event.detail !== 1 || on === null || act === undefined) return;
    late.current = setTimeout(() => {
      aim.give(on, performance.now());
      acts.refuse(act.off || `“${act.label}” was not pressed yet. Press it once more.`);
    }, TWICE_MS);
  });
  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: the whole row takes the pointer; its first button is the control, and takes the keys.
    // biome-ignore lint/a11y/useKeyWithClickEvents: as above.
    <div
      className={cn("journey-face-row place-row", selected && "journey-face-row-selected")}
      data-tone={row.tone ?? "quiet"}
      data-fresh={row.fresh ? "" : undefined}
      data-returned={returned ? "" : undefined}
      data-inset={row.inset || undefined}
      onClick={press}
      onDoubleClick={press}
      onPointerLeave={cancelLate}
      {...aim.row}
      onPointerEnter={(event) => {
        cancelLate();
        aim.row.onPointerEnter(event);
      }}
    >
      <button
        type="button"
        role={target === undefined ? undefined : "link"}
        data-vrow
        data-place-row={row.id}
        data-row-of={of}
        className="journey-face-pick place-row-pick"
        aria-current={selected ? "true" : undefined}
        aria-describedby={
          (drive !== undefined && named === undefined) || age !== null ? end : undefined
        }
        onKeyDown={(event) => {
          if (event.key !== "Enter" || event.ctrlKey || event.metaKey || event.altKey) return;
          event.preventDefault();
          event.stopPropagation();
          open();
        }}
      >
        {row.icon === undefined ? (
          icons && <span className="journey-face-row-icon" />
        ) : (
          <PlaceGlyph icon={row.icon} className="journey-face-row-icon" />
        )}
        <span className="place-row-words">
          <span className="journey-face-line">
            <span id={name} className="journey-face-name" title={row.title}>
              {row.title}
            </span>
            {named !== undefined && (
              <span className="place-row-drive">
                <span id={whose} className="sr-only">
                  , in {named}
                </span>
                {drive !== undefined && <DriveMark drive={drive} />}
                <span aria-hidden>{named}</span>
              </span>
            )}
            {row.fresh && (
              <span className="place-row-new">
                <span className="sr-only">, new</span>
              </span>
            )}
          </span>
          {row.detail && (
            <>
              <span className="sr-only">, </span>
              <span className="place-row-detail" title={row.detail}>
                {row.detail}
              </span>
            </>
          )}
          {returned && <span className="sr-only">, you were here</span>}
        </span>
      </button>
      {row.acts !== undefined && row.acts.length > 0 && (
        <span className="place-row-acts" data-stay={row.actsStay ? "" : undefined}>
          <span className="place-row-acts-over" {...(row.actsStay ? {} : aim.acts)}>
            {row.acts.map((act) => (
              <ActButton
                key={act.id}
                act={act}
                id={`${row.id}/${act.id}`}
                acts={acts}
                of={cn(name, named !== undefined && whose)}
                className={act.icon && "place-stone-act-iconed"}
                onTarget={onTarget}
                onBeforeTarget={select}
              />
            ))}
          </span>
        </span>
      )}
      <span className="place-row-end" id={end}>
        {drive !== undefined && named === undefined && (
          <>
            <span className="sr-only">
              in {drive.domain}
              {age !== null && ", "}
            </span>
            <DriveMark drive={drive} />
          </>
        )}
        {age !== null && row.atMs != null && (
          <time
            className="journey-face-date"
            dateTime={new Date(row.atMs).toISOString()}
            title={wholeTime(row.atMs)}
          >
            {age}
          </time>
        )}
      </span>
      {target !== undefined && (
        <button
          type="button"
          className="journey-face-detach"
          // Two conversations can be called the same: what they say tells them apart. Avoid
          // doubling "Open" when a row's title already begins with it (e.g. "Open Account").
          aria-label={`${row.title.startsWith("Open ") ? row.title : `Open ${row.title}`}${named === undefined ? "" : `, in ${named}`}${row.detail ? `, ${row.detail}` : ""}`}
          title={row.title.startsWith("Open ") ? row.title : `Open ${row.title}`}
          onClick={own((event) => {
            if (row.opens) {
              press(event);
            } else {
              ignoreSecond();
              open();
            }
          })}
          onDoubleClick={own()}
        >
          <ArrowRight className="size-4" aria-hidden />
        </button>
      )}
    </div>
  );
}
