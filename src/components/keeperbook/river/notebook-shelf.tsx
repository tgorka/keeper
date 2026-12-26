/**
 * A notebook as a shelf on its stone (story 3.4), in the place of its list: its pages in two columns, and under them, as the
 * rows they are, the folders and other files. What is selected is the river's own selection, so it is the same row when the
 * list comes back. The map's keys work on a tile as on a row (`data-row`): Enter selects it and then opens it.
 */
import {
  type KeyboardEvent,
  type MouseEvent,
  memo,
  type ReactNode,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { logFailure } from "@/lib/failure";
import type { PaperTheme } from "@/lib/keeperbook/page-style";
import {
  layPages,
  type RiverHit,
  type RiverSort,
  type TilePage,
} from "@/lib/keeperbook/river/lay-pages";
import type { Notebook, PageEntry, Shelf } from "@/lib/keeperbook/shelf";
import { TEMPLATES } from "@/lib/keeperbook/templates";
import type { DrawThumbnail } from "@/lib/keeperbook/thumbnail";
import type { PageTemplate } from "@/lib/keeperbook/types";
import { CONFLICT_COPY, NO_PAGES, PAGE_STATES } from "../shelf/words";
import { InkPicture, readingFrom } from "./ink-picture";
import { NOT_HERE } from "./page-preview";
import { windowShelf } from "./window-shelf";
import "./river-parts.css";
import { usePaper } from "./use-paper";

export interface NotebookShelfProps<H extends RiverHit> {
  readonly notebook: Notebook;
  /** The stone's node: what the map finds its rows by. */
  readonly stone: string;
  /** What the river's list holds, in its order. */
  readonly items: readonly H[];
  readonly sort: RiverSort;
  /** There is more of it to read. */
  readonly more: boolean;
  readonly onMore: () => void;
  readonly selected: string | null;
  readonly onPick: (hit: H) => void;
  readonly onOpen: (hit: H) => void;
  readonly onMenu?: (event: MouseEvent<HTMLElement>, hit: H) => void;
  /** Opens a page the map has no node of yet. */
  readonly onOpenPage: (page: PageEntry) => void | Promise<void>;
  /** A row of the river's list, for what is no page. */
  readonly renderRow: (hit: H) => ReactNode;
  /** Writes a row's date as the river does. */
  readonly dateOf: (date: string) => string | null;
  /** Where it was scrolled to, and is again; without one the selected page is brought into sight. */
  readonly startAt?: number;
  readonly onTop?: (top: number) => void;
  /** A row to bring into view and focus, as an opened link asks for; told once that is done. */
  readonly reveal?: string | null;
  readonly onRevealed?: () => void;
  /** The rows moved: whatever hangs on them is measured again. */
  readonly measure?: () => void;
  readonly shelf?: Shelf;
  readonly draw?: DrawThumbnail;
}

export function NotebookShelf<H extends RiverHit>({
  notebook,
  stone,
  items,
  sort,
  more,
  onMore,
  selected,
  onPick,
  onOpen,
  onMenu,
  onOpenPage,
  renderRow,
  dateOf,
  startAt = 0,
  onTop,
  reveal = null,
  onRevealed,
  measure,
  shelf = windowShelf(),
  draw,
}: NotebookShelfProps<H>) {
  const paper = usePaper();
  const scroller = useRef<HTMLDivElement>(null);
  const { pages, failed, read } = usePages(shelf, notebook);
  const { tiles, rest } = useMemo(
    () => layPages(pages ?? [], items, sort, more),
    [pages, items, sort, more],
  );
  /** Only what this device has: a shelf on the map brings no page from the network. */
  const local = useMemo(
    () => readingFrom(shelf, { pageText: async (page) => (await shelf.pageHere?.(page)) ?? null }),
    [shelf],
  );

  const latest = useRef({ onPick, onOpen, onMenu, onOpenPage });
  latest.current = { onPick, onOpen, onMenu, onOpenPage };
  const [acts] = useState(() => ({
    pick: ({ hit, page }: TilePage<H>) =>
      hit === null ? latest.current.onOpenPage(page) : latest.current.onPick(hit),
    open: ({ hit, page }: TilePage<H>) =>
      hit === null ? latest.current.onOpenPage(page) : latest.current.onOpen(hit),
    menu: (event: MouseEvent<HTMLElement>, { hit }: TilePage<H>) => {
      if (hit !== null) latest.current.onMenu?.(event, hit);
    },
  }));

  const drawn = pages !== null;
  const measured = useRef(measure);
  measured.current = measure;
  // biome-ignore lint/correctness/useExhaustiveDependencies: once, when the tiles have come.
  useEffect(() => {
    const box = scroller.current;
    if (!drawn || box === null) return;
    if (startAt > 0) box.scrollTop = startAt;
    else box.querySelector('[aria-current="true"]')?.scrollIntoView({ block: "nearest" });
    measured.current?.();
  }, [drawn]);
  // As the river's list does: a row that is not read yet is read on for, and one that is not there is given up. Its tile may
  // come later than the row, with the pages.
  const listed = reveal !== null && items.some(({ node }) => node.id === reveal);
  // biome-ignore lint/correctness/useExhaustiveDependencies: each part of the list that comes is looked through once.
  useEffect(() => {
    if (reveal === null || listed) return;
    if (more) onMore();
    else onRevealed?.();
  }, [reveal, listed, items.length, more]);
  useEffect(() => {
    if (!listed) return;
    const row = scroller.current?.querySelector<HTMLElement>(`[data-row="${CSS.escape(reveal)}"]`);
    if (row == null) return;
    row.scrollIntoView({ block: "nearest" });
    row.focus({ preventScroll: true });
    onRevealed?.();
  });

  return (
    // biome-ignore lint/a11y/noStaticElementInteractions: arrows move the focus among the buttons in it, as in the river's list.
    <div
      ref={scroller}
      className="kb-shelf"
      onScroll={(event) => {
        onTop?.(event.currentTarget.scrollTop);
        measure?.();
      }}
      onKeyDown={moveOverShelf}
    >
      {failed && (
        <div className="journey-face-notice" role="alert">
          <span>Couldn’t read the pages of this notebook.</span>
          <button type="button" className="journey-face-clear" onClick={read}>
            Retry
          </button>
        </div>
      )}
      {pages === null && !failed && (
        <p className="journey-face-empty" role="status">
          Reading pages…
        </p>
      )}
      {drawn && tiles.length === 0 && !more && (
        <p className="kb-shelf-none" role="status">
          {NO_PAGES}
        </p>
      )}
      {tiles.length > 0 && (
        <ul className="kb-tiles" aria-label={`Pages of ${notebook.name}`}>
          {tiles.map((tile) => (
            <Tile
              key={tile.page.id}
              tile={tile}
              page={tile.page}
              node={tile.hit?.node.id ?? null}
              date={dateOf(tile.hit?.node.date ?? isoDay(tile.page.changedMs))}
              stone={stone}
              selected={tile.hit !== null && tile.hit.node.id === selected}
              shelf={local}
              paper={paper}
              draw={draw}
              acts={acts}
            />
          ))}
        </ul>
      )}
      {drawn && rest.length > 0 && (
        <ul className="kb-rest" aria-label={`Folders and other files of ${notebook.name}`}>
          {rest.map((hit) => (
            <li key={hit.node.id}>{renderRow(hit)}</li>
          ))}
        </ul>
      )}
      {drawn && more && (
        <button type="button" className="journey-face-more" onClick={onMore}>
          Show more files
        </button>
      )}
    </div>
  );
}

/** The day `ms` lies in here, as the graph writes days. */
function isoDay(ms: number): string {
  const day = new Date(ms);
  const two = (value: number) => String(value).padStart(2, "0");
  return `${day.getFullYear()}-${two(day.getMonth() + 1)}-${two(day.getDate())}`;
}

/** The notebook's pages, those too that wait on this device; `null` until they were read once. */
function usePages(shelf: Shelf, notebook: Notebook) {
  const [state, setState] = useState<{ pages: readonly PageEntry[] | null; failed: boolean }>({
    pages: null,
    failed: false,
  });
  const latest = useRef(notebook);
  latest.current = notebook;
  const [asked, setAsked] = useState(0);
  // biome-ignore lint/correctness/useExhaustiveDependencies: `asked` is Retry, and a notebook is known by its id.
  useEffect(() => {
    let reading = 0;
    const read = () => {
      reading += 1;
      const own = reading;
      shelf.pages(latest.current, latest.current).then(
        (next) => {
          if (own !== reading) return;
          setState((before) =>
            JSON.stringify(before.pages) === JSON.stringify(next) && !before.failed
              ? before
              : { pages: keepSame(before.pages, next), failed: false },
          );
        },
        (error: unknown) => {
          if (own !== reading) return;
          logFailure("keeperbook.riverShelf")(error);
          setState(({ pages }) => ({ pages, failed: true }));
        },
      );
    };
    setState({ pages: null, failed: false });
    read();
    const stop = shelf.subscribe(read);
    return () => {
      reading = Number.NaN;
      stop();
    };
  }, [shelf, notebook.id, asked]);
  return { ...state, read: () => setAsked((count) => count + 1) };
}

/** A page that did not change stays the object it was, and its tile is not drawn again. */
function keepSame(
  before: readonly PageEntry[] | null,
  next: readonly PageEntry[],
): readonly PageEntry[] {
  const known = new Map(before?.map((one) => [one.id, one]));
  return next.map((one) => {
    const old = known.get(one.id);
    return old !== undefined && JSON.stringify(old) === JSON.stringify(one) ? old : one;
  });
}

interface TileProps<H extends RiverHit> {
  readonly tile: TilePage<H>;
  readonly page: PageEntry;
  readonly node: string | null;
  readonly date: string | null;
  readonly stone: string;
  readonly selected: boolean;
  readonly shelf: Shelf;
  readonly paper: PaperTheme;
  readonly draw: DrawThumbnail | undefined;
  readonly acts: {
    pick(tile: TilePage<H>): void;
    open(tile: TilePage<H>): void;
    menu(event: MouseEvent<HTMLElement>, tile: TilePage<H>): void;
  };
}

function TileOf<H extends RiverHit>({
  tile,
  page,
  node,
  date,
  stone,
  selected,
  shelf,
  paper,
  draw,
  acts,
}: TileProps<H>) {
  const [ruling, setRuling] = useState<PageTemplate | null>(null);
  const state = PAGE_STATES[page.state];
  const words = [ruling === null ? null : TEMPLATES[ruling].name, date];
  return (
    <li
      className="kb-tile"
      data-selected={selected ? "" : undefined}
      onContextMenu={(event) => {
        event.stopPropagation();
        acts.menu(event, tile);
      }}
    >
      {/* biome-ignore lint/a11y/useSemanticElements: as every row of the river (`stone-face.tsx`). */}
      <button
        type="button"
        role="link"
        className="kb-tile-pick"
        data-tile=""
        // A page without a node is no row of the map: its keys leave it alone, and a press opens it.
        data-row={node ?? undefined}
        data-row-of={node === null ? undefined : stone}
        aria-current={selected ? "true" : undefined}
        onClick={(event) => {
          event.stopPropagation();
          acts.pick(tile);
        }}
        onDoubleClick={(event) => {
          event.stopPropagation();
          if (node !== null) acts.open(tile);
        }}
      >
        <InkPicture
          shelf={shelf}
          page={page}
          paper={paper}
          draw={draw}
          onRuling={setRuling}
          missing={<span className="kb-ink-words">{NOT_HERE}</span>}
        />{" "}
        <span className="kb-tile-title" title={page.title}>
          {page.title}
        </span>{" "}
        <span className="kb-tile-words">
          <span className="sr-only">Keeperbook page </span>
          {words.filter((one) => one !== null).join(" · ")}{" "}
        </span>
        {state !== undefined && <span className="kb-tile-words">{state.words} </span>}
        {page.conflictCopy && <span className="kb-tile-words">{CONFLICT_COPY} </span>}
      </button>
      {node !== null && (
        <button
          type="button"
          className="kb-tile-open"
          aria-label={`Open ${page.title}`}
          title={`Open ${page.title}`}
          onClick={(event) => {
            event.stopPropagation();
            acts.open(tile);
          }}
        >
          <Outward />
        </button>
      )}
    </li>
  );
}
/** The arrow of the river's rows. Taken from the icons it would be a chunk of its own, which the map had to wait for. */
const Outward = () => (
  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" aria-hidden="true">
    <path d="M7 7h10v10M7 17 17 7" strokeLinecap="round" strokeLinejoin="round" />
  </svg>
);
const Tile = memo(TileOf, (before, after) =>
  (Object.keys(after) as (keyof TileProps<RiverHit>)[]).every(
    // What a tile was laid from is made anew with every reading; its parts say whether it changed.
    (key) => key === "tile" || before[key] === after[key],
  ),
) as typeof TileOf;

/** Arrows over the two columns and on into the rows under them. */
function moveOverShelf(event: KeyboardEvent<HTMLElement>): void {
  if (event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return;
  const on = event.target as HTMLElement;
  const tiles = [...event.currentTarget.querySelectorAll<HTMLElement>("[data-tile]")];
  const rows = [...event.currentTarget.querySelectorAll<HTMLElement>(".kb-rest [data-row]")];
  const all = [...tiles, ...rows];
  const at = all.indexOf(on);
  if (at === -1) return;
  const inTiles = at < tiles.length;
  // Below the last tiles the first row comes next, whichever column it was.
  const down = inTiles ? Math.min(at + 2, tiles.length) : at + 1;
  const up = inTiles ? at - 2 : at - 1;
  const to: Partial<Record<string, number>> = {
    ArrowDown: down,
    ArrowUp: up,
    ...(inTiles ? { ArrowLeft: at - 1, ArrowRight: at + 1 } : {}),
    Home: 0,
    End: all.length - 1,
  };
  const next = to[event.key];
  if (next === undefined) return;
  // Else the map would take the key and walk to another stone.
  event.preventDefault();
  event.stopPropagation();
  all[next]?.focus();
}
