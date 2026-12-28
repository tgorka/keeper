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
  type KeyboardEvent,
  type MouseEvent,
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
import { RIVER_VIEW } from "@/lib/stores/primary-view";
import type { PlaceIcon, PlaceVm } from "./contract";

/** What the map gives the list that stands on it. */
export interface ListOnMap {
  /** The rock it stands on. */
  rock: { left: number; top: number; width: number; height: number };
  Glyph: ComponentType<{ icon: PlaceIcon; className?: string }>;
  /** The view that makes way for it, if one stands there. */
  room: RoomOnRiver | null;
  /** The feature whose stone it covers. */
  standing: string | null;
  /** Another one as soon as the person has gone on by any other way: then the list is over. */
  turn: string;
  /** To the map itself, off whatever stands before it. */
  onRiver(): void;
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

export function PlacesList({ places, map, onClose }: PlacesListProps) {
  const heading = useId();
  const all = useMemo(() => [...places.values()], [places]);
  const listed = useAllPlaces(all);
  // Without a map there is no way to it: `Retry` stands there.
  const rows = map === undefined ? listed.filter(({ view }) => view !== RIVER_VIEW) : listed;
  const list = useRef<HTMLUListElement>(null);
  const [at, setAt] = useState(lastUsed);
  const stop = rows.some(({ key }) => key === at) ? at : (rows[0]?.key ?? null);
  // What had the focus when it was asked for, before it goes from under the list.
  const [opener] = useState(() => {
    const { activeElement, body } = document;
    return activeElement instanceof HTMLElement && activeElement !== body ? activeElement : null;
  });

  // Each row says how its feature is: what the map shows of it now is this list.
  const ids = all.map(({ id }) => id).join("\n");
  useEffect(() => showAlso(ids === "" ? [] : ids.split("\n")), [ids]);

  const rowAt = useCallback(
    (key: string | null) =>
      list.current?.querySelector<HTMLElement>(`[data-listed="${CSS.escape(key ?? "")}"]`),
    [],
  );
  // Its end fades while there are more rows that way.
  const fade = useCallback(() => {
    const el = list.current;
    if (el === null) return;
    el.toggleAttribute("data-above", el.scrollTop > 1);
    el.toggleAttribute("data-below", el.scrollHeight - el.clientHeight - el.scrollTop > 1);
  }, []);
  useLayoutEffect(fade);
  const first = useRef(stop);
  useEffect(() => {
    const row = rowAt(first.current);
    row?.focus({ preventScroll: true });
    row?.scrollIntoView?.({ block: "nearest" });
  }, [rowAt]);

  // Any other way on the map leads off it too: it is no step, and nothing is left of it.
  const turn = useRef(map?.turn);
  const ended = turn.current !== map?.turn;
  const close = useRef(onClose);
  close.current = onClose;
  useEffect(() => {
    if (ended) close.current();
  }, [ended]);

  /** Closes it, and the focus is where it was: what is asked next, asks before the person's own eyes. */
  const leave = () => {
    flushSync(onClose);
    const { activeElement, body } = document;
    if (opener?.isConnected && opener.closest("[inert]") === null)
      opener.focus({ preventScroll: true });
    // A view or a file that made way for it goes on where they were in it.
    else if (map?.room) {
      if (activeElement === null || activeElement === body) map.room.door.focus();
    } else if (document.querySelector("[data-file-box]") === null)
      document.getElementById("journey-places")?.focus({ preventScroll: true });
  };
  const go = (row: ListedPlace, room: boolean) => {
    lastUsed = row.key;
    leave();
    if (row.view === RIVER_VIEW && map !== undefined && map.room === null) map.onRiver();
    else goThere(row, room);
  };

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
    const here = rows.findIndex((row) => row.key === (on ?? stop));
    // Held down it is the press that opened the list, and no choice.
    if (event.repeat && (key === "Enter" || key === " ")) return event.preventDefault();
    if (key === "Enter" && event.shiftKey && on !== undefined) {
      event.preventDefault();
      go(rows[here], true);
      return;
    }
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
    const row = rows[Math.min(Math.max(to, 0), rows.length - 1)];
    setAt(row.key);
    rowAt(row.key)?.focus();
  };

  const { Glyph } = map ?? {};
  const said = (
    <>
      <div className="places-head">
        <h3 id={heading} className="places-title">
          Places
        </h3>
        <button type="button" className="places-back" onClick={leave}>
          Back to {map?.room?.title ?? "river"}
        </button>
      </div>
      <ul ref={list} aria-labelledby={heading} className="places-rows" onScroll={fade}>
        {rows.map((row) => {
          const { key, title, icon, said, place, view } = row;
          const tab = key === stop ? 0 : -1;
          const Icon = "view" in icon ? iconFor(icon.view) : null;
          const here = map?.room
            ? view === map.room.view
            : place !== null && place === map?.standing;
          return (
            <li key={key} className="places-row">
              <button
                type="button"
                data-listed={key}
                className="places-go"
                tabIndex={tab}
                aria-label={nameOf(row)}
                aria-current={here ? "page" : undefined}
                onFocus={() => setAt(key)}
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
                  className="places-room"
                  tabIndex={tab}
                  aria-label={`Open the room of ${title}`}
                  title="Open the room (Shift+Enter)"
                  onClick={() => go(row, true)}
                >
                  Open the room
                </button>
              )}
            </li>
          );
        })}
      </ul>
    </>
  );
  return map === undefined ? (
    // biome-ignore lint/a11y/noStaticElementInteractions: the keys are the rows' own, heard where they bubble to.
    <div className="places-list places-list-plain" onKeyDown={onKeyDown}>
      {said}
    </div>
  ) : (
    // biome-ignore lint/a11y/noStaticElementInteractions: as above.
    <div
      className="journey-stone journey-stone-expanded places-list"
      data-placed=""
      data-places-list=""
      style={map.rock}
      onKeyDown={onKeyDown}
    >
      <div className="journey-face places-face">{said}</div>
    </div>
  );
}
