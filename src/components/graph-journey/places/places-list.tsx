/**
 * Everything keeper has on this device, in one list (all-in-river E04-REQ-01; pictures 3 and 4). The press
 * on `Places` loads it. On the map it stands where a search's answer does, over a stone that stays as it
 * was under it; where the map did not come, it stands in what is there instead (`map` absent).
 *
 * **While it stands, every key, press and gesture is the list's or nobody's: nothing under it hears any.** What is under it is out of
 * reach (`inert`), as a view is that makes way (`room.tsx`) and an open file: whatever of theirs listens on the window asks for that.
 * Escape from anywhere and the first Back of any kind close the list and do nothing else; Forward and the map's own letters are
 * nobody's; with the focus nowhere the arrows, `Home`, `End` and letters are the list's. What stands beside it in sight goes on: the
 * bar, the flags with their chords, the other stones, a field somebody writes in, and keeper's chords for the whole window. What of it
 * leads to where somebody is already leads out of the list.
 *
 * It imports nothing of the map but types: what both use would leave the map's first chunk for one of its
 * own. What is listed is `all-places.ts`, and where a row leads is `go-there.ts`.
 */
import "./places-list.css";
import { ArrowRight, TriangleAlert } from "lucide-react";
import {
  type ComponentType,
  type FocusEvent,
  type KeyboardEvent,
  type MouseEvent,
  type RefObject,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { flushSync } from "react-dom";
import { iconFor } from "@/lib/contributions/icons";
import { type ListedPlace, nameOf } from "@/lib/places/all-places";
import { useAllPlaces } from "@/lib/places/all-places-here";
import { goThere } from "@/lib/places/go-there";
import { showAlso } from "@/lib/places/published";
import type { RoomOnRiver } from "@/lib/room/ground";
import { typedAhead } from "@/lib/typed-ahead";
import type { FaceList } from "../stone-face";
import type { PlaceIcon, PlaceVm } from "./contract";

/** What the map gives the list that stands on it. */
export interface ListOnMap {
  /** The rock it stands on. */
  rock: { left: number; top: number; width: number; height: number };
  Glyph: ComponentType<{ icon: PlaceIcon; className?: string }>;
  /** What scrolls the map's own lists: with their fades, their rail and the line under them that says how many there are. */
  List: typeof FaceList;
  /** The view that makes way for it, if one stands there. */
  room: RoomOnRiver | null;
  /** The feature whose stone it covers. */
  standing: string | null;
  /** Another one as soon as the person has gone on by any other way: then the list is over. */
  turn: string;
  /** What the map's Back calls while the list stands: closes it, and the focus is where it was. */
  leaving: RefObject<() => void>;
}

export interface PlacesListProps {
  /** What stands on the map, by id. */
  places: ReadonlyMap<string, PlaceVm>;
  map?: ListOnMap;
  onClose(): void;
}

/** The row used last in this window: it has the focus the next time. */
let lastUsed: string | null = null;

/** Test-only. */
export const forgetLastPlaceForTest = (): void => {
  lastUsed = null;
};

/** Letters typed further apart than this begin another word. */
const TYPED_MS = 700;
/** A row is as high as one of a folder's (`river-stone-face.tsx`). */
const PITCH = { share: 0, least: 34, most: 34 };
const PAGER = { next: "Next places", first: "Back to the first place" };
const keyOf = ({ key }: ListedPlace) => key;
const nothing = () => {};
const isNowhere = (target: EventTarget | null) =>
  target === null || target === document.body || target === document.documentElement;
const isField = (target: EventTarget | null): target is HTMLElement =>
  target instanceof HTMLElement &&
  (target.isContentEditable || target.matches("input, textarea, select"));
/** Whether a dialog or a menu stands over the list, whose keys they are then. One on the stone under it is nobody's. */
const underAnother = () =>
  [
    ...document.querySelectorAll(
      '[role="dialog"], [role="alertdialog"], [aria-modal="true"], [role="menu"]',
    ),
  ].some((one) => one.closest("[inert]") === null);

export function PlacesList({ places, map, onClose }: PlacesListProps) {
  const heading = useId();
  const all = useMemo(() => [...places.values()], [places]);
  const rows = useAllPlaces(all);
  const root = useRef<HTMLDivElement>(null);
  const list = useRef<HTMLUListElement>(null);
  /** The row to have the focus next, brought into view by whatever scrolls the list. */
  const [wanted, want] = useState<string | undefined>(
    () => (rows.find(({ key }) => key === lastUsed) ?? rows[0])?.key,
  );
  // What had the focus when it was asked for, before it goes from under the list.
  const [opener] = useState(() => {
    const { activeElement, body } = document;
    return activeElement instanceof HTMLElement && activeElement !== body ? activeElement : null;
  });

  // What stands in the river stays as it was, mounted and out of reach, also a stone that comes only now.
  useLayoutEffect(() => {
    const plane = root.current?.closest(".journey-plane");
    if (plane == null) return;
    const under = new Set<Element>();
    const cover = () => {
      for (const stone of plane.querySelectorAll('[data-place="river"]:not([inert])')) {
        stone.setAttribute("inert", "");
        under.add(stone);
      }
    };
    cover();
    const drawn = new MutationObserver(cover);
    drawn.observe(plane, { childList: true, subtree: true });
    return () => {
      drawn.disconnect();
      for (const stone of under) stone.removeAttribute("inert");
    };
  }, []);

  // Each row says how its feature is: what the map shows of it now is this list. That wakes every feed there is, which is work: the list
  // is on the screen first.
  const ids = all.map(({ id }) => id).join("\n");
  const shows = useRef<(() => void) | null>(null);
  useEffect(() => {
    const show = () => {
      const before = shows.current;
      shows.current = showAlso(ids === "" ? [] : ids.split("\n"));
      before?.();
    };
    if (shows.current !== null) return show();
    let timer: ReturnType<typeof setTimeout> | undefined;
    const frame = requestAnimationFrame(() => {
      timer = setTimeout(show);
    });
    return () => {
      cancelAnimationFrame(frame);
      clearTimeout(timer);
    };
  }, [ids]);
  useEffect(() => () => shows.current?.(), []);

  /** The row has the focus: now is the turn of what was typed right after the press, before there was a list to hear it. */
  const revealed = useRef(() => {});
  revealed.current = () => {
    want(undefined);
    for (const key of typedAhead())
      now.current.onKey(new globalThis.KeyboardEvent("keydown", { key }));
  };
  const List = map?.List;
  useEffect(() => {
    if (List !== undefined || wanted === undefined) return;
    list.current?.querySelector<HTMLElement>(`[data-listed="${CSS.escape(wanted)}"]`)?.focus();
    revealed.current();
  }, [List, wanted]);

  // Any other way on the map leads off it too: it is no step, and nothing is left of it.
  const turn = useRef(map?.turn);
  const ended = turn.current !== map?.turn;
  const close = useRef(onClose);
  close.current = onClose;
  useEffect(() => {
    if (ended) close.current();
  }, [ended]);

  // Whoever stands on a row that goes away, for its feature or its view did, stands on the one that takes its place.
  const stood = useRef<{ key: string; at: number } | null>(null);
  const onFocus = ({ target }: FocusEvent<HTMLElement>) => {
    const row = target.closest(".places-row")?.querySelector<HTMLElement>("[data-listed]");
    const at = rows.findIndex(({ key }) => key === row?.dataset.listed);
    stood.current = at < 0 ? null : { key: rows[at].key, at };
  };
  // By the person's own hand: React says nothing of what goes with its element.
  const onBlur = () => {
    stood.current = null;
  };
  useLayoutEffect(() => {
    if (stood.current === null) return;
    const { key, at } = stood.current;
    const now = rows.findIndex((row) => row.key === key);
    stood.current = now < 0 ? null : { key, at: now };
    if (now < 0 && isNowhere(document.activeElement))
      want(rows[Math.min(at, rows.length - 1)]?.key);
  }, [rows]);

  // A scroll takes the row away that has the focus: then the list itself has it, and its keys go on from what is in view.
  const has = useRef(rows);
  has.current = rows;
  const onScrolled = useCallback(() => {
    const was = stood.current;
    if (was === null || !isNowhere(document.activeElement)) return;
    if (has.current.some(({ key }) => key === was.key))
      root.current?.focus({ preventScroll: true });
  }, []);
  const rowOf = (key: string) =>
    root.current?.querySelector<HTMLElement>(`[data-listed="${CSS.escape(key)}"]`);
  /** The rows in view, by their places in the list. */
  const inView = () => {
    const box = root.current?.querySelector(".journey-face-scroller, .places-rows");
    const { top = 0, bottom = 0 } = box?.getBoundingClientRect() ?? {};
    return rows.flatMap(({ key }, at) => {
      const row = rowOf(key)?.getBoundingClientRect();
      const middle = row === undefined ? Number.NaN : (row.top + row.bottom) / 2;
      return middle >= top && middle <= bottom ? [at] : [];
    });
  };

  /** Closes it, and the focus is where it was: what is asked next, asks before the person's own eyes. */
  const leave = () => {
    const at = document.activeElement;
    flushSync(onClose);
    // Somebody who went on to write beside it stays there.
    if (isField(at) && at.isConnected) return;
    if (at instanceof HTMLElement) at.blur();
    if (opener?.isConnected && opener.closest("[inert]") === null)
      opener.focus({ preventScroll: true });
    // A view or a file that made way for it goes on where they were in it.
    else if (map?.room) map.room.door.focus();
    else if (document.querySelector("[data-file-box]") === null)
      document.getElementById("journey-places")?.focus({ preventScroll: true });
  };
  const go = (row: ListedPlace, full: boolean) => {
    lastUsed = row.key;
    leave();
    goThere(row, full);
  };

  const typed = useRef({ word: "", atMs: 0 });
  /** What a key means from in the list, or with the focus nowhere. Tab goes on, and so do the chords and keys of the whole window. */
  const isMine = ({ key, ctrlKey, metaKey, altKey, isComposing }: globalThis.KeyboardEvent) =>
    !ctrlKey && !metaKey && !altKey && !isComposing && key !== "Tab" && !/^F\d/.test(key);
  const onKey = (event: globalThis.KeyboardEvent) => {
    if (!isMine(event)) return;
    const { key, target } = event;
    event.stopPropagation();
    const on = target instanceof HTMLElement ? target.dataset.listed : undefined;
    const here = rows.findIndex((row) => row.key === on);
    // Held down it is the press that opened the list, and no choice.
    if (event.repeat && (key === "Enter" || key === " ")) return event.preventDefault();
    if (key === "Enter" && event.shiftKey && on !== undefined) {
      event.preventDefault();
      go(rows[here], true);
      return;
    }
    let to: number | undefined;
    if (key === "Home") to = 0;
    else if (key === "End") to = rows.length - 1;
    else if (key === "ArrowDown" || key === "ArrowUp") {
      const down = key === "ArrowDown";
      // From beside the rows, the line under them above all, to what is in view and not to the head of the list.
      const seen = here < 0 ? inView() : [];
      to = here < 0 ? seen[down ? 0 : seen.length - 1] : here + (down ? 1 : -1);
    } else if (key.length === 1 && key !== " ") {
      const now = performance.now();
      const word = now - typed.current.atMs > TYPED_MS ? key : typed.current.word + key;
      typed.current = { word, atMs: now };
      const begins = ({ title }: ListedPlace) => title.toLowerCase().startsWith(word.toLowerCase());
      // A second letter may still be the same row's; one letter alone goes on to the next.
      const from = Math.max(word.length > 1 ? here : here + 1, 0);
      const ahead = [...rows.slice(from), ...rows.slice(0, from)].find(begins);
      to = ahead === undefined ? undefined : rows.indexOf(ahead);
    }
    if (to === undefined) return;
    event.preventDefault();
    const next = Math.min(Math.max(to, 0), rows.length - 1);
    // One in view has the focus where it is; any other is brought into view first.
    if (inView().includes(next)) rowOf(rows[next].key)?.focus({ preventScroll: true });
    else want(rows[next].key);
  };

  // First on the window, before all that hears a key or the mouse's own buttons on the map and in what is under the list.
  const now = useRef({ leave, onKey });
  now.current = { leave, onKey };
  useLayoutEffect(() => {
    if (map !== undefined) map.leaving.current = () => now.current.leave();
  }, [map]);
  useEffect(() => {
    const take = (event: Event) => {
      event.preventDefault();
      event.stopPropagation();
    };
    const onWindowKey = (event: globalThis.KeyboardEvent) => {
      const { key, target, altKey, ctrlKey, metaKey, shiftKey } = event;
      if (event.defaultPrevented || event.isComposing || underAnother()) return;
      const inside = target instanceof Node && root.current?.contains(target) === true;
      const field = !inside && isField(target);
      // A list of choices that is open beside it closes by its own Escape.
      if (field && target.getAttribute("aria-expanded") === "true") return;
      const plain = !altKey && !ctrlKey && !metaKey;
      const step = altKey && !ctrlKey && !metaKey && !shiftKey;
      const back = !field && ((plain && key === "[") || (step && key === "ArrowLeft"));
      if (back || (plain && !shiftKey && key === "Escape")) {
        take(event);
        if (!event.repeat) now.current.leave();
      } else if (!field && ((plain && key === "]") || (step && key === "ArrowRight"))) take(event);
      else if (isNowhere(target)) now.current.onKey(event);
      // On the bar a button keeps its own keys, and the map has none of its letters.
      else if (!inside && !field && plain && (key === "Home" || (key.length === 1 && key !== " ")))
        event.stopPropagation();
    };
    const onWindowMouse = (event: globalThis.MouseEvent) => {
      if ((event.button !== 3 && event.button !== 4) || event.defaultPrevented) return;
      if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey || underAnother())
        return;
      take(event);
      if (event.button === 3) now.current.leave();
    };
    // Whatever leads to where somebody is does nothing by itself, a flag or a row of the menu: here it leads out of the list.
    const onWindowClick = ({ target }: globalThis.MouseEvent) => {
      const here = target instanceof Element ? target.closest("[aria-current]") : null;
      if (here !== null && !root.current?.contains(here)) now.current.leave();
    };
    window.addEventListener("click", onWindowClick, true);
    window.addEventListener("keydown", onWindowKey, true);
    window.addEventListener("mouseup", onWindowMouse, true);
    return () => {
      window.removeEventListener("click", onWindowClick, true);
      window.removeEventListener("keydown", onWindowKey, true);
      window.removeEventListener("mouseup", onWindowMouse, true);
    };
  }, []);
  /** A menu asked for on the list would be that of what is under it. */
  const onContextMenu = (event: MouseEvent) => {
    event.preventDefault();
    event.stopPropagation();
  };

  const { Glyph } = map ?? {};
  const renderRow = (row: ListedPlace) => {
    const { key, title, icon, said, place, view } = row;
    const Icon = "view" in icon ? iconFor(icon.view) : null;
    const here = map?.room ? view === map.room.view : place !== null && place === map?.standing;
    return (
      <div className="places-row">
        <button
          type="button"
          data-vrow=""
          data-listed={key}
          className="places-go"
          aria-label={nameOf(row)}
          aria-current={here ? "page" : undefined}
          onClick={(event: MouseEvent) => go(row, event.shiftKey)}
        >
          {Icon !== null ? (
            <Icon className="places-icon" aria-hidden />
          ) : (
            Glyph !== undefined &&
            "place" in icon && <Glyph icon={icon.place} className="places-icon" />
          )}
          <span className="places-name">{title}</span>
          {said !== null && (
            <span className="places-said" data-tone={said.tone}>
              {said.tone === "warn" && <TriangleAlert className="places-icon" aria-hidden />}
              <span className="places-words">{said.text}</span>
            </span>
          )}
          <ArrowRight className="places-icon places-arrow" aria-hidden />
        </button>
        {place !== null && view !== null && (
          <button
            type="button"
            className="places-full"
            aria-label={`Full screen: ${title}`}
            title="Full screen (Shift+Enter)"
            onClick={() => go(row, true)}
          >
            Full screen
          </button>
        )}
      </div>
    );
  };
  const said = (
    <>
      <div className="places-head">
        <h3 id={heading} className="places-title">
          Places
        </h3>
        <button type="button" className="places-back" onClick={leave}>
          {map === undefined ? "Close" : `Back to ${map.room?.title ?? "river"}`}
        </button>
      </div>
      {List === undefined ? (
        <ul ref={list} aria-labelledby={heading} className="places-rows">
          {rows.map((row) => (
            <li key={row.key}>{renderRow(row)}</li>
          ))}
        </ul>
      ) : (
        <List
          reading
          items={rows}
          total={rows.length}
          more={false}
          failed={false}
          label="Places"
          idOf={keyOf}
          pitch={PITCH}
          startAt={0}
          onTop={nothing}
          onMore={nothing}
          onRetry={nothing}
          pager={PAGER}
          reveal={wanted ?? null}
          restore
          onRevealed={() => revealed.current()}
          measure={onScrolled}
          renderRow={renderRow}
        />
      )}
    </>
  );
  const own = {
    ref: root,
    tabIndex: -1,
    "aria-labelledby": heading,
    onKeyDown: (event: KeyboardEvent) => {
      // What the map does with a letter or an arrow is not meant here, and React brings it there by itself.
      if (isMine(event.nativeEvent)) event.stopPropagation();
      onKey(event.nativeEvent);
    },
    onFocus,
    onBlur,
    onContextMenu,
  };
  return map === undefined ? (
    // biome-ignore lint/a11y/useSemanticElements: a list with its title, not a form's fieldset.
    <div role="group" className="places-list places-list-plain" {...own}>
      {said}
    </div>
  ) : (
    // biome-ignore lint/a11y/useSemanticElements: as above.
    <div
      role="group"
      className="journey-stone journey-stone-expanded places-list"
      data-placed=""
      data-places-list=""
      // A native view on the stone lies over all the page draws: it gives way (`agents-inside/covers.ts`).
      data-over-view=""
      style={map.rock}
      {...own}
    >
      <div className="journey-face places-face">{said}</div>
    </div>
  );
}
