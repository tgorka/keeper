/**
 * Everything keeper has on this device, in one list (all-in-river E04-REQ-01; pictures 3 and 4). The press
 * on `Places` loads it. On the map it stands where a search's answer does, over a stone that stays as it
 * was under it; where the map did not come, it stands in what is there instead (`map` absent).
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
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { flushSync } from "react-dom";
import { underDialog } from "@/lib/chord";
import { iconFor } from "@/lib/contributions/icons";
import { type ListedPlace, nameOf } from "@/lib/places/all-places";
import { useAllPlaces } from "@/lib/places/all-places-here";
import { goThere } from "@/lib/places/go-there";
import { showAlso } from "@/lib/places/published";
import type { RoomOnRiver } from "@/lib/room/ground";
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

export function PlacesList({ places, map, onClose }: PlacesListProps) {
  const heading = useId();
  const all = useMemo(() => [...places.values()], [places]);
  const rows = useAllPlaces(all);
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

  // Each row says how its feature is: what the map shows of it now is this list.
  const ids = all.map(({ id }) => id).join("\n");
  useEffect(() => showAlso(ids === "" ? [] : ids.split("\n")), [ids]);

  const List = map?.List;
  useEffect(() => {
    if (List !== undefined || wanted === undefined) return;
    list.current?.querySelector<HTMLElement>(`[data-listed="${CSS.escape(wanted)}"]`)?.focus();
    want(undefined);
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

  /** Closes it, and the focus is where it was: what is asked next, asks before the person's own eyes. */
  const leave = () => {
    flushSync(onClose);
    const { activeElement } = document;
    if (opener?.isConnected && opener.closest("[inert]") === null)
      opener.focus({ preventScroll: true });
    // A view or a file that made way for it goes on where they were in it.
    else if (map?.room) {
      if (isNowhere(activeElement)) map.room.door.focus();
    } else if (document.querySelector("[data-file-box]") === null)
      document.getElementById("journey-places")?.focus({ preventScroll: true });
  };
  const go = (row: ListedPlace, full: boolean) => {
    lastUsed = row.key;
    leave();
    goThere(row, full);
  };

  // Its title or the empty space in it was pressed, and the focus is nowhere: Escape is the list's still, before anybody's under it.
  const leaving = useRef(leave);
  leaving.current = leave;
  useEffect(() => {
    const hear = (event: globalThis.KeyboardEvent) => {
      if (event.key !== "Escape" || !isNowhere(event.target) || underDialog()) return;
      if (event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return;
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) leaving.current();
    };
    window.addEventListener("keydown", hear, true);
    return () => window.removeEventListener("keydown", hear, true);
  }, []);

  const typed = useRef({ word: "", atMs: 0 });
  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    const { key, target } = event;
    if (event.ctrlKey || event.metaKey || event.altKey || event.nativeEvent.isComposing) return;
    // What the map does with a letter or an arrow is not meant here.
    if (key !== "Tab") event.stopPropagation();
    if (key === "Escape") {
      event.preventDefault();
      if (!event.repeat) leave();
      return;
    }
    const on = target instanceof HTMLElement ? target.dataset.listed : undefined;
    const here = rows.findIndex((row) => row.key === on);
    // Held down it is the press that opened the list, and no choice.
    if (event.repeat && (key === "Enter" || key === " ")) return event.preventDefault();
    if (key === "Enter" && event.shiftKey && on !== undefined) {
      event.preventDefault();
      go(rows[here], true);
      return;
    }
    // On the map the list has moved the focus itself by now, but from the head of it.
    let to = { ArrowDown: here + 1, ArrowUp: here - 1, Home: 0, End: rows.length - 1 }[key];
    if (to === undefined && key.length === 1 && key !== " ") {
      const now = performance.now();
      const word = now - typed.current.atMs > TYPED_MS ? key : typed.current.word + key;
      typed.current = { word, atMs: now };
      const begins = ({ title }: ListedPlace) => title.toLowerCase().startsWith(word.toLowerCase());
      // A second letter may still be the same row's; one letter alone goes on to the next.
      const from = word.length > 1 ? here : here + 1;
      const ahead = [...rows.slice(from), ...rows.slice(0, from)].find(begins);
      to = ahead === undefined ? undefined : rows.indexOf(ahead);
    }
    if (to === undefined) return;
    event.preventDefault();
    want(rows[Math.min(Math.max(to, 0), rows.length - 1)].key);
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
          onRevealed={() => want(undefined)}
          measure={nothing}
          renderRow={renderRow}
        />
      )}
    </>
  );
  return map === undefined ? (
    // biome-ignore lint/a11y/noStaticElementInteractions: the keys are the rows' own, heard where they bubble to.
    <div
      className="places-list places-list-plain"
      onKeyDown={onKeyDown}
      onFocus={onFocus}
      onBlur={onBlur}
    >
      {said}
    </div>
  ) : (
    // biome-ignore lint/a11y/noStaticElementInteractions: as above.
    <div
      className="journey-stone journey-stone-expanded places-list"
      data-placed=""
      data-places-list=""
      // A native view on the stone lies over all the page draws: it gives way (`agents-inside/covers.ts`).
      data-over-view=""
      style={map.rock}
      onKeyDown={onKeyDown}
      onFocus={onFocus}
      onBlur={onBlur}
    >
      <div className="journey-face places-face">{said}</div>
    </div>
  );
}
