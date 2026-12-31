/**
 * An agent's surface on the river's large stone (D-125, *On the River*): the list of those that are open, and
 * one of them under keeper's own line. The surface is drawn as everywhere, by what the panel strip draws it
 * with; what is here is the way to it and back.
 *
 * No agent moves the person: one that comes while they stand here is a row more, and one that goes takes only
 * its own row. The focus is moved where what had it is gone, and never from somebody who is elsewhere.
 *
 * Under a view of keeper's nothing is drawn here, for that view may have the panel strip: a surface stands in one
 * place at a time. What was typed is in the mirror, and is handed to Rust as the person goes.
 *
 * Loaded ONLY by standing there, through `import()` from `src/lib/places/agent-surfaces.tsx`.
 */
import { ArrowLeft } from "lucide-react";
import {
  type FocusEvent,
  type KeyboardEvent,
  type RefObject,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import { useStore } from "zustand";
import { A2UI_SOURCE_BADGE, A2uiPanelContent, a2uiPanelName } from "@/components/a2ui/a2ui-panel";
import { SurfaceOriginWords } from "@/components/a2ui/panel-origin";
import type { DrawnFaceProps } from "@/components/graph-journey/places/contract";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { logFailure } from "@/lib/failure";
import { onPrincipal, principalNow } from "@/lib/keeperbook/session/principal";
import { ago } from "@/lib/places/ago";
import { followPresses, meantForAnother, RIPE_MS } from "@/lib/presses";
import { plainLine } from "@/lib/stores/a2ui/saved-names";
import { a2uiApp, heldBeside } from "@/lib/stores/a2ui-app";
import type { A2uiSurfaceEntry } from "@/lib/stores/a2ui-mirror";
import {
  a2uiStoneStore,
  clearSubjects,
  onStone,
  openSurface,
  rememberScroll,
  scrolledTo,
  seeList,
  standOnSurfaces,
  subjectFor,
  surfacesOnStone,
} from "@/lib/stores/a2ui-stone";
import { RIVER_VIEW, usePrimaryView } from "@/lib/stores/primary-view";
import { AskAboutThis } from "./saved/ask-about-this";
import { sayTaken } from "./saved/say";

export const NONE_OPEN = "No agent surface is open now.";
export const LIST_LEAD = "Agents drew these, and they are still open.";

/** The most of a title shown: it is its agent's, and has no bound of its own. */
const TITLE_LETTERS = 120;
const nameOf = ({ title, surfaceId }: A2uiSurfaceEntry): string =>
  plainLine(a2uiPanelName(title, surfaceId), TITLE_LETTERS) || surfaceId;

/** How long a drawing that is on its way is waited for. */
const COMES_MS = 2_000;
/** How often an age is said anew. */
const AGE_MS = 30_000;

/** How old a surface is, as far as this window knows it. */
export const ageOf = (cameMs: number | undefined, nowMs: number): string => {
  if (cameMs === undefined) return "Opened earlier";
  const old = nowMs - cameMs;
  return `Opened ${ago(old < 60_000 ? 0 : old)}`;
};

const isLost = () => document.activeElement === null || document.activeElement === document.body;
const isTyping = (target: EventTarget): target is HTMLElement =>
  target instanceof HTMLElement &&
  target.matches("textarea, select, input:not([type=checkbox]):not([type=radio])");

export function SurfacesFace({ title, kept, onKept }: DrawnFaceProps) {
  const isSeen = usePrimaryView() === RIVER_VIEW;
  const surfaces = useStore(a2uiApp().store, (state) => state.surfaces);
  const slots = useStore(heldBeside, (state) => state.slots);
  const stone = useStore(a2uiStoneStore);
  const here = onStone({ surfaces }, slots, stone);
  const shown = here.find(({ surfaceId }) => surfaceId === stone.open) ?? null;
  const face = useRef<HTMLDivElement>(null);

  // As they come to stand: what a step back brings again, else the only one there is. Later nothing opens by
  // itself, for they may be reading the list or writing in another.
  const first = useRef(kept?.threadId ?? null);
  const [isSettled, setIsSettled] = useState(false);
  useLayoutEffect(() => {
    setIsSettled(true);
    const [there, one] = [surfacesOnStone(), first.current];
    first.current = null;
    if (a2uiStoneStore.getState().open !== null) return;
    if (one !== null && there.some(({ surfaceId }) => surfaceId === one)) openSurface(one);
    else if (there.length === 1 && there[0] !== undefined) openSurface(there[0].surfaceId, false);
  }, []);
  const alive = useRef(false);
  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
      // Not when it is mounted twice, as React does while it is developed.
      queueMicrotask(() => {
        if (!alive.current) openSurface(null);
      });
    };
  }, []);
  useEffect(() => (isSeen ? standOnSurfaces() : undefined), [isSeen]);

  const open = shown?.surfaceId ?? null;
  const say = useRef(onKept);
  say.current = onKept;
  // The visit keeps which one stood here, by its id and in memory alone, so that a step back brings it.
  useEffect(() => {
    say.current(open === null ? null : { environmentId: null, threadId: open });
  }, [open]);

  useEffect(followPresses, []);
  const moved = useRef<Moved>(new Map());
  const listing = isSeen && open === null;
  useLayoutEffect(() => {
    if (!listing) moved.current.clear();
  }, [listing]);
  useGoneSurface(face, here, stone.open, open, isSeen, moved);
  useFocusOnChange(face, open);

  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    if (event.key === "Tab") return;
    const inside = event.currentTarget.contains(event.target as Node);
    if (event.key === "Escape") {
      if (event.defaultPrevented || event.nativeEvent.isComposing || !inside) return;
      const typing = isTyping(event.target);
      // On from the list or from the only one there is, it leads off the stone, as on any other.
      if (!typing && !event.repeat && !(open !== null && stone.fromList)) return;
      event.preventDefault();
      event.stopPropagation();
      if (event.repeat) return;
      if (typing) home(face.current)?.focus({ preventScroll: true });
      else openSurface(null);
      return;
    }
    // The map's letters and arrows mean something else here. A chord is keeper's.
    if (inside && (event.ctrlKey || event.metaKey || event.altKey)) return;
    event.stopPropagation();
  };

  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: it keeps the map's keys from what is typed in it
    <div
      ref={face}
      className="dark room-river place-stone-surface flex min-h-0 flex-1 flex-col text-foreground"
      data-agent-surfaces=""
      onKeyDown={onKeyDown}
    >
      {!isSeen ? null : shown === null ? (
        <SurfaceList title={title} surfaces={here} isSettled={isSettled} moved={moved} />
      ) : (
        // Another surface is another panel: nothing of one reaches the next.
        <OpenSurface
          key={shown.surfaceId}
          entry={shown}
          news={here.filter(({ surfaceId }) => stone.fresh.includes(surfaceId)).length}
        />
      )}
    </div>
  );
}

const home = (face: HTMLElement | null) =>
  face?.querySelector<HTMLElement>("[data-focus-home]") ?? null;
const rowOf = (face: HTMLElement | null, surfaceId: string) =>
  face?.querySelector<HTMLElement>(`[data-surface-row="${CSS.escape(surfaceId)}"]`) ?? null;

/**
 * When something else came under the person's hands, by row, and for the {@link ALL} where a whole panel stood there.
 * A press right after that was meant for what was there before; and whoever was writing writes on for a moment, where
 * a space would press the row that has the focus. A row that did not move hears every press: else an agent that
 * opens and closes a panel all the time would keep the person from all the others.
 */
type Moved = Map<string, number>;
const ALL = "";
const movedMs = (moved: Moved, row: string): number =>
  Math.max(moved.get(ALL) ?? 0, moved.get(row) ?? 0);

/** The one that has the place of `gone` in `ids`: the next that is still `here`, else the last before it. */
function nextOf(ids: readonly string[], gone: string, here: readonly string[]): string | null {
  const at = Math.max(0, ids.indexOf(gone));
  const isHere = (id: string) => here.includes(id);
  return ids.slice(at).find(isHere) ?? ids.slice(0, at).reverse().find(isHere) ?? null;
}

/**
 * The surface that is open went: the list is back. The focus goes to the row that has its place, where it is
 * lost; and what became of the panel is said, with the way back.
 */
function useGoneSurface(
  face: RefObject<HTMLElement | null>,
  here: readonly A2uiSurfaceEntry[],
  wanted: string | null,
  open: string | null,
  isSeen: boolean,
  moved: RefObject<Moved>,
): void {
  const last = useRef<{ open: string | null; ids: readonly string[] }>({ open: null, ids: [] });
  const went = useRef<{ gone: string; ids: readonly string[] } | null>(null);
  useLayoutEffect(() => {
    const was = last.current;
    if (wanted !== null && open === null && was.open === wanted) {
      went.current = { gone: wanted, ids: was.ids };
      if (isSeen) moved.current.set(ALL, Date.now());
      openSurface(null);
      // Under a view it went from nobody's eyes, and one that moved to a slot of the map is there still.
      const isGone = a2uiApp().store.getState().surfaces[wanted] === undefined;
      if (isSeen && isGone) void sayTaken(wanted).catch(logFailure("a2ui.taken"));
    }
    const ids = here.map(({ surfaceId }) => surfaceId);
    last.current = { open, ids };
    if (went.current === null || open !== null || wanted !== null) return;
    const { gone, ids: before } = went.current;
    went.current = null;
    if (!isLost()) return;
    // Others may have gone with it. With none left the title has the focus, and no letter falls to the map; after a
    // `Dismiss` by the keyboard the way back takes it from there (`say.tsx`).
    const to = nextOf(before, gone, ids);
    (to === null ? home(face.current) : rowOf(face.current, to))?.focus({ preventScroll: true });
  });
}

/** From the list to a surface and back: the way back has the focus there, and here the row they came from. */
function useFocusOnChange(face: RefObject<HTMLElement | null>, open: string | null): void {
  const was = useRef(open);
  useLayoutEffect(() => {
    const before = was.current;
    was.current = open;
    if (before === open || !isLost()) return;
    const to =
      open !== null
        ? face.current?.querySelector<HTMLElement>("[data-all-surfaces]")
        : before !== null && rowOf(face.current, before);
    if (to) to.focus({ preventScroll: true });
  }, [open, face]);
}

/**
 * Keeps how far `find`'s box is scrolled, under the name `of`, and puts it back as the person left it once what
 * is drawn in it is as long again: a drawing comes a moment after its box.
 */
function useKeptScroll(find: () => HTMLElement | null, of: string): void {
  const look = useRef(find);
  useLayoutEffect(() => {
    const box = look.current();
    if (box === null) return;
    let wanted = scrolledTo(of);
    const settle = () => {
      if (wanted === 0) return;
      box.scrollTop = wanted;
      if (box.scrollTop >= wanted - 1) over();
    };
    const over = () => {
      wanted = 0;
      clearTimeout(timer);
      watch.disconnect();
    };
    const hear = () => {
      if (wanted === 0) rememberScroll(of, box.scrollTop);
    };
    const watch = new MutationObserver(settle);
    const timer = setTimeout(over, COMES_MS);
    watch.observe(box, { childList: true, subtree: true });
    settle();
    box.addEventListener("scroll", hear, { passive: true });
    // Whoever scrolls by themselves is where they want to be.
    box.addEventListener("wheel", over, { passive: true });
    return () => {
      over();
      box.removeEventListener("scroll", hear);
      box.removeEventListener("wheel", over);
    };
  }, [of]);
}

/**
 * `surfaces` as the list had them when it was opened. One that comes while it stands is the last: no row moves from
 * under a pointer that is about to press it. Opened anew, the list has the newest first again.
 */
function useSteadyRows(
  surfaces: readonly A2uiSurfaceEntry[],
  list: RefObject<HTMLElement | null>,
  moved: RefObject<Moved>,
) {
  const order = useRef<readonly string[]>([]);
  /** When a row left an index of the list: a new row landing there within the half second is held too. */
  const vacated = useRef<Map<number, number>>(new Map());
  const here = new Map(surfaces.map((entry) => [entry.surfaceId, entry]));
  const ids = [...new Set([...order.current, ...here.keys()])].filter((id) => here.has(id));
  /** The row that has the focus. What is taken from the page says no blur; a person who goes elsewhere does. */
  const at = useRef<string | null>(null);
  useLayoutEffect(() => {
    const before = order.current;
    order.current = ids;
    const now = Date.now();
    // What stands from the place of the first that went on, stood elsewhere until now.
    const from = before.findIndex((id) => !here.has(id));
    if (from >= 0) {
      for (const id of before) if (!here.has(id)) moved.current.delete(id);
      for (const id of ids.slice(from)) moved.current.set(id, now);
      for (let i = ids.length; i < before.length; i += 1) vacated.current.set(i, now);
    }
    for (let i = 0; i < ids.length; i += 1) {
      const leftAt = vacated.current.get(i);
      if (leftAt === undefined) continue;
      vacated.current.delete(i);
      const id = ids[i];
      if (id !== undefined && now - leftAt < RIPE_MS) moved.current.set(id, now);
    }
    if (at.current === null || ids.includes(at.current) || !isLost()) return;
    const to = nextOf(before, at.current, ids);
    if (to !== null) moved.current.set(to, now);
    at.current = null;
    const face = list.current?.parentElement ?? null;
    (to === null ? home(face) : rowOf(face, to))?.focus({ preventScroll: true });
  });
  const onFocus = (event: FocusEvent<HTMLElement>) => {
    at.current = event.target.dataset.surfaceRow ?? null;
  };
  const onBlur = () => {
    at.current = null;
  };
  return { rows: ids.flatMap((id) => here.get(id) ?? []), onFocus, onBlur };
}

function SurfaceList({
  title,
  surfaces,
  isSettled,
  moved,
}: {
  title: string;
  surfaces: readonly A2uiSurfaceEntry[];
  /** It stands: no other thing is opened in its place as the person comes. */
  isSettled: boolean;
  moved: RefObject<Moved>;
}) {
  const { came, fresh } = useStore(a2uiStoneStore);
  useEffect(() => (isSettled ? seeList() : undefined), [isSettled]);
  const [, again] = useState(0);
  useEffect(() => {
    const timer = setInterval(() => again((n) => n + 1), AGE_MS);
    return () => clearInterval(timer);
  }, []);
  const list = useRef<HTMLDivElement>(null);
  const { rows, ...hears } = useSteadyRows(surfaces, list, moved);
  useKeptScroll(() => list.current, "");
  const heading = useId();
  return (
    <>
      <header className="flex shrink-0 flex-col gap-1 px-3 pt-2 pb-3">
        <div className="flex items-baseline justify-between gap-3">
          <h3
            id={heading}
            tabIndex={-1}
            data-focus-home=""
            className="text-title outline-none focus-visible:underline"
          >
            {title}
          </h3>
          {rows.length > 0 && (
            <span className="shrink-0 text-meta text-muted-foreground tabular-nums">
              {rows.length} open
            </span>
          )}
        </div>
        {/* No live region: an agent that opens and closes one would have it read out each time. What the person does
            moves their focus, or has a notice. */}
        <p className="text-sm text-muted-foreground">{rows.length === 0 ? NONE_OPEN : LIST_LEAD}</p>
      </header>
      <div ref={list} className="min-h-0 flex-1 overflow-y-auto px-1.5 py-1.5">
        {rows.length > 0 && (
          <ul
            // biome-ignore lint/a11y/noRedundantRoles: WebKit drops a list's role once its markers are styled away
            role="list"
            aria-labelledby={heading}
            className="m-0 flex list-none flex-col p-0"
            onFocus={hears.onFocus}
            onBlur={hears.onBlur}
          >
            {rows.map((entry) => {
              const { surfaceId } = entry;
              return (
                <li key={surfaceId} className="border-t border-border/40">
                  <button
                    type="button"
                    data-surface-row={surfaceId}
                    onClick={(event) => {
                      const atMs = movedMs(moved.current, surfaceId);
                      if (!meantForAnother(atMs, event)) openSurface(surfaceId);
                    }}
                    onKeyDown={(event) => {
                      onRowKey(event);
                      // They are still writing what they wrote when their panel went.
                      if (/^\S$/u.test(event.key)) moved.current.set(surfaceId, Date.now());
                    }}
                    // The map draws the ring, as for every button on it.
                    className="flex w-full min-w-0 flex-col gap-0.5 rounded-md px-2 py-2 text-left hover:bg-secondary focus-visible:bg-secondary"
                  >
                    <span className="flex w-full min-w-0 items-baseline justify-between gap-3">
                      <span className="min-w-0 break-words text-sm font-medium">
                        <bdi>{nameOf(entry)}</bdi>
                      </span>
                      {fresh.includes(surfaceId) && (
                        <span className="shrink-0 text-meta font-medium text-primary">New</span>
                      )}
                    </span>
                    <span className="min-w-0 text-meta text-muted-foreground [overflow-wrap:anywhere]">
                      <SurfaceOriginWords surfaceId={surfaceId} /> ·{" "}
                      {ageOf(came[surfaceId], Date.now())}
                    </span>
                  </button>
                </li>
              );
            })}
          </ul>
        )}
      </div>
    </>
  );
}

/** Up, Down, Home and End go from row to row; Tab does as well. */
function onRowKey(event: KeyboardEvent<HTMLElement>): void {
  if (event.ctrlKey || event.metaKey || event.altKey) return;
  const rows = [
    ...(event.currentTarget.closest("ul")?.querySelectorAll<HTMLElement>("[data-surface-row]") ??
      []),
  ];
  const at = rows.indexOf(event.currentTarget);
  const to = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: rows.length - 1 }[event.key];
  if (to === undefined) return;
  event.preventDefault();
  rows[Math.max(0, Math.min(to, rows.length - 1))]?.focus();
}

function OpenSurface({
  entry,
  news,
}: {
  entry: A2uiSurfaceEntry;
  /** How many others came meanwhile: said on the way to them, and nowhere else. */
  news: number;
}) {
  const { surfaceId } = entry;
  const name = nameOf(entry);
  const who = useSyncExternalStore(onPrincipal, principalNow);
  const subject = useStore(a2uiStoneStore, ({ subjects }) => subjectFor(subjects, surfaceId, who));
  const [refused, setRefused] = useState<string | null>(null);
  useEffect(
    () =>
      onPrincipal(() => {
        clearSubjects();
        setRefused(null);
      }),
    [],
  );
  const [heading, badge] = [useId(), useId()];
  const box = useRef<HTMLElement>(null);
  useKeptScroll(
    () => box.current?.querySelector<HTMLElement>("[data-a2ui-drawing]") ?? null,
    surfaceId,
  );
  // However they go, by Back, a flag or a view over the stone: what they typed goes to Rust now, and not only
  // after the pause it waits for.
  useEffect(
    () => () => {
      void a2uiApp().flushTyped(surfaceId).catch(logFailure("a2ui.stone"));
    },
    [surfaceId],
  );
  return (
    <section
      ref={box}
      aria-labelledby={`${heading} ${badge}`}
      className="@container/stone flex min-h-0 flex-1 flex-col"
    >
      <header className="flex shrink-0 flex-wrap items-center gap-x-2 gap-y-1 px-3 pt-1 pb-1.5 @max-[360px]/stone:gap-y-0.5 @max-[360px]/stone:px-2 @max-[360px]/stone:py-1">
        <Button
          type="button"
          variant="ghost"
          size="sm"
          data-all-surfaces=""
          className="shrink-0 @max-[360px]/stone:h-7 @max-[360px]/stone:px-1.5"
          onClick={() => openSurface(null)}
        >
          <ArrowLeft aria-hidden />
          All surfaces
          {news > 0 && <span className="text-primary">{news} new</span>}
        </Button>
        <h3
          id={heading}
          tabIndex={-1}
          data-focus-home=""
          title={name}
          className="min-w-[min(10rem,100%)] flex-1 break-words text-title outline-none focus-visible:underline @max-[360px]/stone:order-1 @max-[360px]/stone:basis-full @max-[360px]/stone:text-sm @max-[360px]/stone:leading-snug"
        >
          <bdi>{name}</bdi>
        </h3>
        <Badge id={badge} variant="outline" className="shrink-0">
          {A2UI_SOURCE_BADGE}
        </Badge>
        {subject !== null && (
          <AskAboutThis
            subject={subject}
            onRefused={setRefused}
            className="@max-[360px]/stone:order-2 @max-[360px]/stone:h-7 @max-[360px]/stone:px-2"
          />
        )}
      </header>
      {refused !== null && (
        <p role="alert" className="shrink-0 px-3 pb-1.5 text-sm font-medium text-destructive">
          {refused}
        </p>
      )}
      <A2uiPanelContent surfaceId={surfaceId} name={name} />
    </section>
  );
}
