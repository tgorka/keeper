/**
 * The ways back (MW/AD-5): what the two arrows unfold into, what a walk writes to the kept history, and
 * the stone that shows it. It comes by itself once the map stands (`AFTER_MAP` in
 * `check:journey-chunks`), so the map waits for none of it and holds only what it is handed here. The
 * list and the rows of the stone come with the press that asks for them.
 */
import { type ReactNode, type RefObject, useEffect, useMemo, useRef } from "react";
import type { GraphRiverNodeVm } from "@/lib/core/gen/operations";
import { isNote, onNoteGone } from "@/lib/notes/gone";
import type { Atlas } from "../atlas";
import type { RiverMenuEntry, RiverMenuState } from "../context-menu";
import { came, pressedPart } from "../pressed";
import type { SearchQuestion } from "../search-question";
import type { SearchState } from "../use-search";
import type { HistoryVisit, PlacesPort, PlaceTarget, PlaceVm } from "./contract";
import { HISTORY_PLACE } from "./history-place";
import { linksOf } from "./links";
import { type Stood, useHistoryPlace, visitWriter } from "./use-history";
import type { Places } from "./use-places";
import type { Walk } from "./use-walk";
import { LIST_LABEL, listed, Unfold } from "./visit-unfold";
import type { Way } from "./visits";

/** The list itself: the first one asked for loads it. */
export const VISIT_LIST = pressedPart("the list", () => import("./visit-list"));

/** What the map hands over, as it is now. */
export interface WaysBackProps {
  port: PlacesPort | undefined;
  atlas: Atlas | null;
  walk: Walk;
  places: Pick<Places, "byId">;
  search: Pick<SearchState, "waiting" | "isWaiting" | "open">;
  menu: Pick<RiverMenuState, "label"> | null;
  openButtonMenu(button: HTMLButtonElement, label: string, entries: RiverMenuEntry[]): void;
  goTarget(target: PlaceTarget, through?: string | null): void;
  askFrom(question: SearchQuestion, through?: string | null): void;
  setRefusal(sentence: string | null): void;
  /** The stone of the history, or none where nothing is kept. */
  setHistory(places: readonly PlaceVm[]): void;
  /** What the map calls with a file that is opened. */
  fileOpened: RefObject<((node: GraphRiverNodeVm) => void) | null>;
}

/** The narrow part of one way, with its list. */
function Listing({ way, ...ways }: WaysBackProps & { way: Way }) {
  const { port, atlas, walk, places, menu, openButtonMenu, goTarget, setRefusal } = ways;
  // On a step's way, what lies there from where it leads.
  const here = () => walk.landing.current ?? walk.capture();
  const visits = () => listed(walk.visited(), way, here());
  const label = LIST_LABEL[way];
  const kept = port?.history !== undefined;
  const list = async (button: HTMLButtonElement) => {
    const asked = walk.ticket();
    // They may have gone on while it was loaded.
    if (VISIT_LIST.get() === null) {
      if (!(await came(VISIT_LIST, setRefusal)) || asked !== walk.ticket()) return;
    }
    const whole: PlaceTarget = { to: "place", id: HISTORY_PLACE, own: true };
    const entries = VISIT_LIST.get()?.visitEntries({
      visits: visits(),
      isRoot: (focus) => atlas?.isRoot(focus) ?? false,
      placeIcon: (id) => places.byId.get(id)?.icon,
      choose: (visit) => walk.goStraight(way === "back" ? "goBack" : "goForward", visit),
      ...(kept ? { whole: () => goTarget(whole) } : {}),
    });
    if (entries !== undefined) openButtonMenu(button, label, entries);
  };
  const offered = kept || visits().length > 0;
  return <Unfold way={way} open={menu?.label === label} onList={offered ? list : undefined} />;
}

/** Writes where the person comes to and what they open, and says what the stone `History` holds. */
function Keeping(ways: WaysBackProps) {
  const { port, atlas, walk, places, search } = ways;
  const { goTarget, askFrom, setRefusal, setHistory, fileOpened } = ways;
  const { byId } = places;
  const go = useRef<(visit: HistoryVisit, row: string) => void>(() => {});
  go.current = ({ what, title }, row) => {
    if (what.kind === "node") goTarget({ to: "node", link: what.link }, row);
    else if (what.kind === "search") askFrom(what.question, row);
    else if (byId.has(what.id)) goTarget({ to: "place", id: what.id, own: true }, row);
    else setRefusal(`${title} is not here now.`);
  };
  const place = useHistoryPlace(port, atlas?.drives, go);
  useEffect(() => setHistory(place === null ? [] : [place]), [place, setHistory]);

  // A note that is gone, as an empty new one is once it is closed, is nowhere behind or ahead.
  const { forget } = walk;
  useEffect(() => onNoteGone((gone) => forget(({ file }) => isNote(file?.note, gone))), [forget]);

  const { came: how } = walk;
  const writer = useMemo(() => visitWriter(port?.history, how), [port, how]);
  const stands = (): Stood | null => {
    const here = walk.capture();
    // What is on its way does not stand yet, and an open file is written as it opens.
    if (
      here === null ||
      here.file != null ||
      atlas === null ||
      search.waiting ||
      search.isWaiting()
    )
      return null;
    const { stand, title } = here;
    if (stand.at === "room") return null;
    if (stand.at === "answer") return { at: "answer", question: stand.question, title };
    if (stand.at === "place") {
      const place = byId.get(stand.id);
      // What a drawn face is called is not the map's to write down.
      return place === undefined || place.face.draw ? null : { at: "place", id: stand.id, title };
    }
    const { focus } = here.request;
    const [link] = focus === null ? [] : linksOf(atlas, focus);
    if (focus === null || link === undefined) return null;
    return { at: "folder", focus, link, title, root: atlas.isRoot(focus) };
  };
  const standsRef = useRef(stands);
  standsRef.current = stands;
  // At every drawing: what stands is compared, not when it was made. After the map's own effects, one
  // of which says that an answer is somewhere new.
  useEffect(() => {
    const now = stands();
    queueMicrotask(() => writer.stands(now, search.open.get()));
    fileOpened.current = (node) => {
      const [link = node.link] = atlas === null ? [] : linksOf(atlas, node.id);
      writer.opened(link, node.title);
    };
  });
  useEffect(
    () =>
      search.open.subscribe(() => {
        if (!search.open.get()) {
          queueMicrotask(() => {
            if (!search.open.get()) writer.stands(standsRef.current(), false);
          });
        }
      }),
    [search.open, writer],
  );
  return null;
}

export const waysBack =
  (ways: WaysBackProps) =>
  (way: Way): ReactNode => (
    <>
      <Listing way={way} {...ways} />
      {way === "back" && <Keeping {...ways} />}
    </>
  );
