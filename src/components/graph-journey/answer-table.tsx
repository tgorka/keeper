/**
 * A query's answer on the search stone (E05-REQ-16, E05-REQ-17; EXPERIENCE.md › A table): its
 * columns, drive by drive, with what stands on the map to be opened, picked and inspected as a row
 * of a list is; one row alone as a sheet, its path drawn down the stone. And the button that copies
 * it.
 *
 * All that only an answer with columns needs is here, in a chunk of its own (INV-15). It imports no
 * module of the river's own chunk, which stays one entry with one export: what it shares with the
 * list is handed to it ({@link AnswerTools}). What a drive supplies is React text (INV-12).
 */
import { ChevronDown, ChevronUp, Hash, type LucideIcon } from "lucide-react";
import {
  createContext,
  Fragment,
  type KeyboardEvent,
  type MouseEvent,
  type ReactNode,
  useCallback,
  useContext,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { logFailure } from "@/lib/failure";
import { cn } from "@/lib/utils";
import {
  type ColumnShape,
  columnsOf,
  FEW,
  numberText,
  type Shown,
  shownOf,
  type Thing,
  thingsIn,
  type Way,
} from "./answer-cells";
import { type CopyAs, copied } from "./answer-copy";
import type { SearchHit } from "./atlas";
import type { RiverMenuEntry } from "./context-menu";
import type { DriveMark } from "./drive-marks";
import type { ReferenceMark } from "./reference";
import type { fileType } from "./stone-face";
import type { AnswerCell, AnswerPart } from "./use-search";
import "./answer-table.css";

/** Rows drawn at first, and past the last one in view: a query may answer thousands. */
const AHEAD = 60;
/** At most so many rows have the room for what a longer text says. */
const ROOMY = 12;
/** What a row's text takes, the head of the columns, and a drive's. */
const [TEXT, HEAD, DRIVE] = [23, 34, 40];
/** The air over and under a row's text, at least and at most. */
const [LEAST_AIR, MOST_AIR] = [5, 11];
/** Letters of one text that are drawn, in a cell and on a sheet: a drive may hold a book in one. */
const [IN_CELL, ON_SHEET] = [600, 20_000];

/** What a thing looks like and where it is, as the stone's list has it. */
export interface AnswerTools {
  /** The stone's id among the map's. */
  of: string;
  fileType: typeof fileType;
  DriveMark: typeof DriveMark;
  ReferenceMark: typeof ReferenceMark;
  /** What opens a file. */
  Arrow: LucideIcon;
  /** Where a result is, in words. */
  placeOf(hit: SearchHit): string;
}

export interface AnswerTableProps {
  parts: readonly AnswerPart[];
  /** The same at every drawing. */
  tools: AnswerTools;
  /** The result that is picked, by its id. */
  picked: string | null;
  canOpen(hit: SearchHit): boolean;
  onPick(hit: SearchHit): void;
  onOpen(hit: SearchHit): void;
  onMenu(event: MouseEvent<HTMLElement>, hit: SearchHit): void;
  /** Above the first row: back to the field. */
  onLeaveTop(): void;
  /** A result to bring into view and focus. */
  reveal: string | null;
  onRevealed(): void;
  /** Results to mark as new, by their ids: what a kept search has found since it was last looked at. */
  fresh?: ReadonlySet<string>;
}

/** What a thing in a cell needs of the table around it. */
interface Acts
  extends Pick<
    AnswerTableProps,
    "tools" | "picked" | "fresh" | "canOpen" | "onPick" | "onOpen" | "onMenu"
  > {
  /** The one thing Tab goes to; the arrows go to the others. */
  tab: string | null;
  /**
   * What names the drive of the row a thing is in, while several drives answer: no browser tells a
   * screen reader that a drive's heading is that of the rows under it.
   */
  driveOf(at: string): string | undefined;
  /** Reconcile the roving Tab stop whenever a cell expands or folds its extra links. */
  onToggleThings(): void;
}
const ActsContext = createContext<Acts | null>(null);

const count = (n: number) => n.toLocaleString("en");

/** A thing on the map as a row of a list is; a tag is only its word. `at` is its own in the table. */
function ThingLink({ thing, at, open }: { thing: Thing; at: string; open?: boolean }) {
  const acts = useContext(ActsContext);
  const { title, node, hit } = thing;
  if (hit === null || acts === null) {
    return (
      <span className="journey-answer-tag" title={title}>
        <Hash className="journey-face-row-icon" aria-hidden />
        <span className="journey-answer-name">{title}</span>
      </span>
    );
  }
  const collection = node.kind === "Collection";
  const { Icon, tone } = acts.tools.fileType({
    title,
    collection,
    extension: hit.placed?.fileExtension,
    source: node.source,
  });
  const picked = acts.picked === hit.id;
  return (
    <>
      {/* biome-ignore lint/a11y/useSemanticElements: it opens as a list's row does (stone-face.tsx). */}
      <button
        type="button"
        role="link"
        className="journey-answer-thing"
        data-tone={tone}
        data-row={hit.id}
        data-row-of={acts.tools.of}
        data-at={at}
        tabIndex={acts.tab === at ? 0 : -1}
        aria-current={picked ? "true" : undefined}
        aria-describedby={acts.driveOf(at)}
        title={title}
        onClick={(event) => {
          event.stopPropagation();
          acts.onPick(hit);
        }}
        onDoubleClick={(event) => {
          event.stopPropagation();
          if (!collection && acts.canOpen(hit)) acts.onOpen(hit);
        }}
        onContextMenu={(event) => {
          event.stopPropagation();
          acts.onMenu(event, hit);
        }}
      >
        <Icon className="journey-face-row-icon" aria-hidden />
        <span className="journey-answer-name">{title}</span>
        <acts.tools.ReferenceMark node={node} />
        {acts.fresh?.has(hit.id) && (
          <span className="journey-answer-new">
            <span className="sr-only">, new</span>
          </span>
        )}
      </button>
      {open && picked && !collection && acts.canOpen(hit) && (
        <button
          type="button"
          tabIndex={-1}
          className="journey-answer-open"
          data-at={at}
          aria-label={`Open ${title}`}
          title={`Open ${title}`}
          onClick={(event) => {
            event.stopPropagation();
            acts.onOpen(hit);
          }}
        >
          <acts.tools.Arrow className="size-4" aria-hidden />
        </button>
      )}
    </>
  );
}

/** Where a thing with room to itself is. */
function Where({ hit }: { hit: SearchHit | null }) {
  const acts = useContext(ActsContext);
  if (hit === null || acts === null) return null;
  return <span className="journey-answer-where">{acts.tools.placeOf(hit)}</span>;
}

/** Some things, and how many more: a press shows those that came with them. */
function Things({ things, more, at }: { things: readonly Thing[]; more: number; at: string }) {
  const acts = useContext(ActsContext);
  const [all, setAll] = useState(false);
  const shown = all ? things : things.slice(0, FEW);
  const rest = things.length + more - shown.length;
  return (
    <span className="journey-answer-things">
      {shown.map((thing, n) => (
        // biome-ignore lint/suspicious/noArrayIndexKey: a cell's things never move, and one may be there twice.
        <ThingLink key={n} thing={thing} at={`${at}.${n}`} />
      ))}
      {things.length > FEW ? (
        <button
          type="button"
          tabIndex={-1}
          className="journey-answer-rest"
          data-at={`${at}.rest`}
          aria-expanded={all}
          aria-label={all ? "Show fewer" : `Show ${count(rest)} more`}
          onClick={(event) => {
            event.stopPropagation();
            const next = !all;
            if (!next) {
              // WebKit pointer activation may not move focus onto the toggle button before
              // removing the folded links; keep focus inside the cell if an expanded link had it.
              const active = document.activeElement;
              const btn = event.currentTarget;
              const cell = btn.parentElement;
              if (active instanceof HTMLElement && active !== btn && cell?.contains(active)) {
                const idx = Number(active.dataset.at?.split(".").pop());
                if (idx >= FEW) btn.focus({ preventScroll: true });
              }
            }
            setAll(next);
            acts?.onToggleThings();
          }}
        >
          {all ? "fewer" : `+${count(rest)}`}
        </button>
      ) : (
        // As many as came: a row that holds very many things brings few of each cell's.
        more > 0 && <span className="journey-answer-quiet">+{count(more)}</span>
      )}
      {all && more > 0 && <span className="journey-answer-quiet">and {count(more)} more</span>}
    </span>
  );
}

const wayWords = ({ words, forward }: Way) => (forward ? words : `${words}, the other way`);

type Path = Extract<Shown, { is: "path" }>;

/** `Harbor → Boat ← Winter costs`: each arrow goes as its relation does. */
function PathLine({ path, at }: { path: Path; at: string }) {
  return (
    <span className="journey-answer-path">
      {path.steps.map(({ thing, way }, n) => (
        // biome-ignore lint/suspicious/noArrayIndexKey: a path's steps never move.
        <span key={n} className="journey-answer-step">
          {way !== null && (
            <span className="journey-answer-way" title={way.words}>
              <span aria-hidden>{way.forward ? "→" : "←"}</span>
              <span className="sr-only">{wayWords(way)}</span>
            </span>
          )}
          <ThingLink thing={thing} at={`${at}.${n}`} />
        </span>
      ))}
      {path.more > 0 && <span className="journey-answer-quiet">→ … {count(path.more)} more</span>}
    </span>
  );
}

/** A path with the stone to itself: down it, each step with where it is and what joins it. */
function PathTrail({ path, at }: { path: Path; at: string }) {
  return (
    <ol className="journey-answer-trail">
      {path.steps.map(({ thing, way }, n) => (
        // biome-ignore lint/suspicious/noArrayIndexKey: a path's steps never move.
        <li key={n}>
          {way !== null && (
            <span className="journey-answer-way" data-forward={way.forward ? "" : undefined}>
              <span className="journey-answer-line" aria-hidden />
              <span aria-hidden>{way.words}</span>
              <span className="sr-only">{wayWords(way)}</span>
            </span>
          )}
          <span className="journey-answer-stop">
            <ThingLink thing={thing} at={`${at}.${n}`} open />
            <Where hit={thing.hit} />
          </span>
        </li>
      ))}
      {path.more > 0 && (
        <li>
          <span className="journey-answer-quiet">… and {count(path.more)} more</span>
        </li>
      )}
    </ol>
  );
}

function CellIn({
  shown,
  column,
  at,
  alone = false,
}: {
  shown: Shown;
  column: ColumnShape;
  at: string;
  /** It has a line of the stone to itself. */
  alone?: boolean;
}): ReactNode {
  switch (shown.is) {
    case "nothing":
      return (
        <span className="journey-answer-quiet">
          <span aria-hidden>–</span>
          <span className="sr-only">nothing</span>
        </span>
      );
    case "number": {
      const text = numberText(shown.value, shown.text, column.decimals);
      return <span title={text === shown.text ? undefined : shown.text}>{text}</span>;
    }
    case "thing":
      return (
        <span className="journey-answer-one">
          <ThingLink thing={shown.thing} at={`${at}.0`} open />
          {alone && <Where hit={shown.thing.hit} />}
        </span>
      );
    case "things":
      return <Things things={shown.things} more={shown.more} at={at} />;
    case "path":
      return alone ? <PathTrail path={shown} at={at} /> : <PathLine path={shown} at={at} />;
    case "words": {
      const most = alone ? ON_SHEET : IN_CELL;
      const text = shown.text.length > most ? `${shown.text.slice(0, most)}…` : shown.text;
      return (
        <span className="journey-answer-text" title={alone ? undefined : text}>
          {text.split(/(\/)/).map((part, n) =>
            // A path goes over to the next line after a folder, not inside its name.
            // biome-ignore lint/suspicious/noArrayIndexKey: a text's parts never move.
            part === "/" ? <Fragment key={n}>/{<wbr />}</Fragment> : part,
          )}
        </span>
      );
    }
  }
}

/** Everything in a cell that can be gone to. */
const PLACES = "[data-row], [data-at$='.rest']";

/** The thing `el` is, or the first of the cell whose `+4` it is, by its place in the table. */
const placeAt = (el: Element | null): string | null =>
  el?.closest<HTMLElement>("[data-at]")?.dataset.at?.replace(/rest$/, "0") ?? null;

/** The cursor goes to `el`, scrolled into view as little as shows it whole. */
function gone(el: HTMLElement) {
  el.focus({ preventScroll: true });
  // Without a layout there is nothing to scroll.
  el.scrollIntoView?.({ block: "nearest", inline: "nearest" });
}

/** How much of the top of the rows their heads stand over: the columns' names, and a drive's. */
const headOf = (el: HTMLElement): number =>
  [el.querySelector("thead"), el.querySelector<HTMLElement>(".journey-answer-drive")].reduce(
    (sum, head) => sum + (head?.offsetHeight ?? 0),
    0,
  );

/** A row of the answer. */
interface Line {
  /** The same row when the answer is read again: by what stands in it, where something does. */
  key: string;
  cells: readonly { kind: AnswerCell["kind"]; shown: Shown }[];
  /** What can be gone to in it, by its cell and its place there. */
  places: readonly { at: string; hit: SearchHit }[];
}

/** Every drive's rows as lines, one drive after another. */
function linesOf(parts: readonly AnswerPart[]): Line[][] {
  let index = -1;
  return parts.map(({ rows }) => {
    const twins = new Map<string, number>();
    return rows.map((row) => {
      index += 1;
      const cells = row.map((cell) => ({ kind: cell.kind, shown: shownOf(cell) }));
      const places = cells.flatMap(({ shown }, column) =>
        thingsIn(shown).flatMap(({ hit }, n) =>
          hit === null ? [] : [{ at: `${column}.${n}`, hit }],
        ),
      );
      const said = places.map(({ at, hit }) => `${at} ${hit.id}`).join("\n");
      const twin = twins.get(said) ?? 0;
      twins.set(said, twin + 1);
      return { key: said === "" ? `${index}` : `${twin} ${said}`, cells, places };
    });
  });
}

export default function AnswerTable(props: AnswerTableProps) {
  const { parts, tools, picked, fresh, canOpen, onPick, onOpen, onMenu, onLeaveTop } = props;
  const { reveal, onRevealed } = props;
  const region = useRef<HTMLElement>(null);
  const columns = useMemo(() => columnsOf(parts), [parts]);
  const drives = useMemo(() => linesOf(parts), [parts]);
  const lines = useMemo(() => drives.flat(), [drives]);
  const sheet = lines.length === 1;
  const [drawn, setDrawn] = useState(AHEAD);
  const [seen, setSeen] = useState({
    from: 1,
    to: lines.length,
    row: 0,
    height: 0,
    more: "",
    down: false,
  });
  /** Where the cursor was last, and where a key sends it once that is drawn. */
  const [last, setLast] = useState<string | null>(null);
  const [wanted, setWanted] = useState<{ line: number; column: number } | null>(null);
  const [thingsToggle, setThingsToggle] = useState(0);
  const onToggleThings = useCallback(() => setThingsToggle((n) => n + 1), []);

  // The first thing there is has the table's place in the Tab order, until another was gone to. The
  // rows themselves have it where that is not drawn, and where there is nothing to go to at all.
  const first = useMemo(() => {
    const line = lines.findIndex(({ places }) => places.length > 0);
    return line < 0 ? null : `${line}.${lines[line].places[0].at}`;
  }, [lines]);
  const tab = last ?? first;
  const [bare, setBare] = useState(first === null);
  // biome-ignore lint/correctness/useExhaustiveDependencies: lines, drawn, and thingsToggle change which [data-row] elements exist in the DOM.
  useLayoutEffect(() => {
    const el = region.current;
    if (el === null) return;
    // What has the cursor may be in another row since the answer was read again, and what had it may
    // have been folded away.
    const at = el.contains(document.activeElement) ? placeAt(document.activeElement) : null;
    const there = (one: string | null) =>
      one !== null && el.querySelector(`[data-row][data-at="${one}"]`) !== null;
    if (at !== null && there(at)) setLast(at);
    else if (last !== null && !there(last)) setLast(null);
    setBare(!there(at) && !there(tab));
  }, [lines, last, tab, drawn, thingsToggle]);

  // ── What is in view ──
  const look = useCallback(() => {
    const el = region.current;
    if (el === null) return;
    const rows = [...el.querySelectorAll<HTMLElement>("[data-index]")];
    const top = el.scrollTop + headOf(el);
    const bottom = el.scrollTop + el.clientHeight;
    const whole = rows.filter(
      (row) => row.offsetTop >= top - 2 && row.offsetTop + row.offsetHeight <= bottom + 2,
    );
    // One row can be taller than the stone.
    if (whole.length === 0) {
      whole.push(...rows.filter((row) => row.offsetTop + row.offsetHeight > top).slice(0, 1));
    }
    const row = rows[rows.length - 1]?.offsetHeight ?? 0;
    // Without a layout there is no telling: everything is in view.
    const [from, to] =
      row === 0 || whole.length === 0
        ? [1, lines.length]
        : [Number(whole[0].dataset.index) + 1, Number(whole[whole.length - 1].dataset.index) + 1];
    const more = [
      el.scrollLeft > 1 ? "left" : "",
      el.scrollLeft < el.scrollWidth - el.clientWidth - 1 ? "right" : "",
      el.scrollTop < el.scrollHeight - el.clientHeight - 1 ? "below" : "",
    ].join(" ");
    const down = el.scrollTop > 1;
    const height = el.clientHeight;
    setSeen((held) =>
      held.from === from &&
      held.to === to &&
      held.row === row &&
      held.height === height &&
      held.more === more &&
      held.down === down
        ? held
        : { from, to, row, height, more, down },
    );
    if (row > 0) {
      setDrawn((held) => Math.max(held, Math.min(lines.length, Math.ceil(bottom / row) + AHEAD)));
    }
  }, [lines]);
  // The rows share the stone's height while they all fit on it; any more are close together.
  const heads = HEAD + (parts.length > 1 ? parts.length * DRIVE : 0);
  const room = ((seen.height - heads) / lines.length - TEXT) / 2;
  const air = Math.min(MOST_AIR, Math.max(LEAST_AIR, Math.floor(room)));
  // biome-ignore lint/correctness/useExhaustiveDependencies: more rows, or closer ones, have others in view.
  useLayoutEffect(look, [look, drawn, air]);
  const looks = useRef(look);
  looks.current = look;
  const scrollFrame = useRef(0);
  const onScroll = useCallback(() => {
    if (scrollFrame.current !== 0) return;
    scrollFrame.current = requestAnimationFrame(() => {
      scrollFrame.current = 0;
      looks.current();
    });
  }, []);
  useEffect(() => () => cancelAnimationFrame(scrollFrame.current), []);
  useEffect(() => {
    if (region.current === null || typeof ResizeObserver === "undefined") return;
    // The inspector rises under it: what has the cursor stays in view. One observer for as long as
    // the table stands: each says its size once as it begins, and one begun at every reading took
    // the reader back to the cursor at every reading.
    const observer = new ResizeObserver(() => {
      const active = document.activeElement;
      if (active !== null && active !== region.current && region.current?.contains(active)) {
        active.scrollIntoView({ block: "nearest", inline: "nearest" });
      }
      looks.current();
    });
    observer.observe(region.current);
    return () => observer.disconnect();
  }, []);

  // ── Where the cursor goes ──
  /** Go to `id` in a line, or to what is nearest to a column of it; whether there is anything drawn. */
  const focusIn = useCallback(
    (line: number, column: number, id?: string): boolean => {
      const row = sheet
        ? region.current
        : region.current?.querySelector<HTMLElement>(`[data-index="${line}"]`);
      const places = [...(row?.querySelectorAll<HTMLElement>(PLACES) ?? [])];
      const away = (el: HTMLElement) => Math.abs(Number(el.dataset.at?.split(".")[1]) - column);
      const target =
        places.find((el) => id !== undefined && el.dataset.row === id) ??
        places.sort((a, b) => away(a) - away(b))[0];
      if (target === undefined) return false;
      gone(target);
      return true;
    },
    [sheet],
  );
  useEffect(() => {
    if (wanted === null || wanted.line >= drawn) return;
    focusIn(wanted.line, wanted.column);
    setWanted(null);
  }, [wanted, drawn, focusIn]);
  useEffect(() => {
    if (reveal === null) return;
    const at = lines.findIndex(({ places }) => places.some(({ hit }) => hit.id === reveal));
    if (at >= drawn) {
      setDrawn(at + AHEAD);
      return;
    }
    // It may stand in no cell as a thing: then the rows have the cursor.
    if (at < 0 || !focusIn(at, 0, reveal)) region.current?.focus({ preventScroll: true });
    onRevealed();
  }, [reveal, lines, drawn, focusIn, onRevealed]);
  // The stone had the cursor while this was loading.
  useEffect(() => {
    const el = region.current;
    if (el !== null && el.closest("[data-search-answer]") === document.activeElement) {
      (el.querySelector<HTMLElement>("[data-row]") ?? el).focus({ preventScroll: true });
    }
  }, []);

  const go = (line: number, column: number) => {
    if (line === 0 && region.current !== null) region.current.scrollTop = 0;
    if (line >= drawn) setDrawn(line + AHEAD);
    setWanted({ line, column });
  };
  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    if (event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return;
    const el = event.currentTarget;
    const target = event.target as HTMLElement;
    const at = target.closest<HTMLElement>("[data-at]")?.dataset.at;
    if (at === undefined) {
      // The arrows scroll what holds only words and numbers, and never walk the map. Where there is
      // something to go to, down goes to the first.
      if (!/^(Arrow|Page|Home|End)/.test(event.key)) return;
      event.stopPropagation();
      if (event.key === "ArrowUp" && el.scrollTop < 1) {
        event.preventDefault();
        onLeaveTop();
      } else if (event.key === "ArrowDown" && first !== null) {
        event.preventDefault();
        const [line, column] = first.split(".").map(Number);
        go(line, column);
      }
      return;
    }
    const acting = ({ places }: Line) => places.length > 0;
    const [line, column] = at.split(".").map(Number);
    /** The next line with something in it, `by` lines further or the nearest there is before that. */
    const next = (by: number): number | null => {
      const way = Math.sign(by);
      const end = Math.min(lines.length - 1, Math.max(0, line + by));
      for (let to = end; to !== line; to -= way) if (acting(lines[to])) return to;
      for (let to = end + way; lines[to] !== undefined; to += way) {
        if (acting(lines[to])) return to;
      }
      return null;
    };
    const page = Math.max(
      1,
      seen.row === 0 ? 10 : Math.floor((el.clientHeight - 2 * seen.row) / seen.row),
    );
    const beside = (by: number) => {
      const places = [...el.querySelectorAll<HTMLElement>(PLACES)];
      const to = places[places.findIndex((one) => one.dataset.at === at) + by];
      // A path alone goes down the stone: up and down are its own.
      if (to !== undefined && (sheet || to.dataset.at?.startsWith(`${line}.`))) {
        gone(to);
        return true;
      }
      return false;
    };
    let to: number | null = null;
    switch (event.key) {
      case "ArrowRight":
      case "ArrowLeft":
        beside(event.key === "ArrowRight" ? 1 : -1);
        break;
      case "ArrowDown":
        if (sheet) beside(1);
        else to = next(1);
        break;
      case "ArrowUp":
        if (sheet ? !beside(-1) : next(-1) === null) {
          el.scrollTop = 0;
          event.preventDefault();
          event.stopPropagation();
          onLeaveTop();
          return;
        }
        if (!sheet) to = next(-1);
        break;
      case "PageDown":
        to = next(page);
        break;
      case "PageUp":
        to = next(-page);
        break;
      case "Home":
        to = next(-lines.length);
        break;
      case "End":
        to = next(lines.length);
        break;
      default:
        return;
    }
    event.preventDefault();
    event.stopPropagation();
    if (to !== null) go(to, column);
  };

  const id = useId();
  const driveOf = useCallback(
    (at: string) => {
      if (parts.length < 2) return undefined;
      let left = Number.parseInt(at, 10);
      const part = parts.findIndex(({ rows }) => {
        left -= rows.length;
        return left < 0;
      });
      return `${id}-${part}`;
    },
    [parts, id],
  );
  const acts = useMemo<Acts>(
    () => ({
      tools,
      picked,
      fresh,
      canOpen,
      onPick,
      onOpen,
      onMenu,
      tab,
      driveOf,
      onToggleThings,
    }),
    [tools, picked, fresh, canOpen, onPick, onOpen, onMenu, tab, driveOf, onToggleThings],
  );
  /** A right click beside a row's things is on the row: on its first. */
  const rowMenu = (first: SearchHit | undefined) => (event: MouseEvent<HTMLElement>) => {
    if (first === undefined) return;
    event.stopPropagation();
    onMenu(event, first);
  };
  const wide = columns.reduce(
    (sum, { numbers, several }) => sum + (numbers ? 0 : several ? 2 : 1),
    0,
  );
  const elapsed = Math.max(0, ...parts.map(({ elapsedMs }) => elapsedMs));
  const where = parts.length === 1 ? parts[0].drive.domain : `${parts.length} drives`;
  const fits = seen.from === 1 && seen.to >= lines.length;
  const onward = seen.to < lines.length;
  let at = -1;
  return (
    <ActsContext value={acts}>
      <section
        ref={region}
        className="journey-answer"
        data-answer-table=""
        data-more={seen.more}
        data-down={seen.down ? "" : undefined}
        aria-label="Rows"
        tabIndex={bare ? 0 : -1}
        onScroll={onScroll}
        onKeyDown={onKeyDown}
        onFocus={(event) => {
          const at = placeAt(event.target);
          if (at !== null) setLast(at);
        }}
      >
        {sheet ? (
          <table className="journey-answer-sheet">
            <tbody>
              {columns.map((column, n) => (
                <tr
                  key={column.name}
                  data-index={n}
                  onContextMenu={rowMenu(
                    lines[0].places.find(({ at }) => at.startsWith(`${n}.`))?.hit,
                  )}
                >
                  <th scope="row">{column.name}</th>
                  <td data-kind={lines[0].cells[n].kind}>
                    <CellIn shown={lines[0].cells[n].shown} column={column} at={`0.${n}`} alone />
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        ) : (
          <>
            <table
              className={cn(
                "journey-answer-table",
                lines.length <= ROOMY && "journey-answer-roomy",
              )}
              style={{ "--wide": Math.max(1, wide), "--air": `${air}px` } as object}
              aria-rowcount={drawn < lines.length ? lines.length + 1 : undefined}
            >
              <thead>
                <tr>
                  {columns.map(({ name, numbers, letters, several }) => (
                    <th
                      key={name}
                      scope="col"
                      data-numbers={numbers ? "" : undefined}
                      data-several={several ? "" : undefined}
                      style={{ minWidth: numbers ? undefined : `${letters}ch` }}
                      title={name}
                    >
                      {name}
                    </th>
                  ))}
                </tr>
              </thead>
              {parts.map(({ drive, rows }, part) => (
                <tbody key={`${drive.server} ${drive.domain}`}>
                  {parts.length > 1 && at + 1 < drawn && (
                    <tr className="journey-answer-drive">
                      <th scope="rowgroup" colSpan={Math.max(1, columns.length)}>
                        <span>
                          <tools.DriveMark drive={drive} />{" "}
                          <span id={`${id}-${part}`}>{drive.domain}</span>
                          <small>
                            {count(rows.length)} {rows.length === 1 ? "row" : "rows"}
                          </small>
                        </span>
                      </th>
                    </tr>
                  )}
                  {drives[part].map((line) => {
                    at += 1;
                    const index = at;
                    if (index >= drawn) return null;
                    const { cells } = line;
                    return (
                      <tr
                        key={line.key}
                        data-index={index}
                        onContextMenu={rowMenu(line.places[0]?.hit)}
                      >
                        {columns.map((column, n) => (
                          <td
                            key={column.name}
                            data-kind={cells[n]?.kind}
                            data-numbers={column.numbers ? "" : undefined}
                            data-several={column.several ? "" : undefined}
                          >
                            {cells[n] !== undefined && (
                              <CellIn shown={cells[n].shown} column={column} at={`${index}.${n}`} />
                            )}
                          </td>
                        ))}
                      </tr>
                    );
                  })}
                </tbody>
              ))}
            </table>
            {drawn < lines.length && (
              <div aria-hidden style={{ height: (lines.length - drawn) * seen.row }} />
            )}
          </>
        )}
      </section>
      <Foot
        text={
          sheet
            ? null
            : fits
              ? `${count(lines.length)} of ${count(lines.length)}`
              : `${count(seen.from)}–${count(seen.to)} of ${count(lines.length)}`
        }
        after={`${where}, ${count(elapsed)} ms`}
        turn={
          sheet || fits
            ? null
            : {
                onward,
                run: () => {
                  const el = region.current;
                  if (el === null) return;
                  const row = el.querySelector<HTMLElement>(`[data-index="${seen.to}"]`);
                  el.scrollTop = onward && row !== null ? row.offsetTop - headOf(el) : 0;
                },
              }
        }
      />
    </ActsContext>
  );
}

/** Which rows these are, of how many, where they are from and how long that took. */
function Foot({
  text,
  after,
  turn,
}: {
  text: string | null;
  after: string;
  turn: { onward: boolean; run(): void } | null;
}) {
  return (
    <div className="journey-answer-foot">
      {turn === null ? (
        text !== null && <span>{text}</span>
      ) : (
        <button
          type="button"
          className="journey-face-more"
          title={turn.onward ? "Next rows" : "Back to the first row"}
          onClick={turn.run}
        >
          {text}
          {turn.onward ? (
            <ChevronDown className="size-3.5" aria-hidden />
          ) : (
            <ChevronUp className="size-3.5" aria-hidden />
          )}
        </button>
      )}
      {text !== null && <span aria-hidden>·</span>}
      <span>{after}</span>
    </div>
  );
}

const FORMATS: { id: CopyAs; label: string }[] = [
  { id: "markdown", label: "Markdown" },
  { id: "csv", label: "CSV" },
  { id: "json", label: "JSON" },
];
/** How long the button says that it is done. */
const SAID_MS = 2_000;
const logCopy = logFailure("journey.answerCopy");

export interface AnswerCopyProps {
  parts: readonly AnswerPart[];
  /** Its menu is open. */
  open: boolean;
  onMenu(button: HTMLButtonElement, entries: RiverMenuEntry[]): void;
}

/** `Copy`, at the right of the stone's head. */
export function AnswerCopy({ parts, open, onMenu }: AnswerCopyProps) {
  const [said, setSaid] = useState<string | null>(null);
  useEffect(() => {
    if (said === null) return;
    const timer = setTimeout(() => setSaid(null), SAID_MS);
    return () => clearTimeout(timer);
  }, [said]);
  const copy = async ({ id, label }: (typeof FORMATS)[number]) => {
    try {
      // A webview may have no clipboard at all.
      if (!navigator.clipboard) throw new Error("no clipboard");
      await navigator.clipboard.writeText(copied(parts, id));
      setSaid(`Copied as ${label}`);
    } catch (error: unknown) {
      logCopy(error);
      setSaid("keeper could not copy it");
    }
  };
  return (
    <Fragment>
      <button
        type="button"
        className="journey-face-sort journey-answer-copy"
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={(event) =>
          onMenu(
            event.currentTarget,
            FORMATS.map((one) => ({
              kind: "item" as const,
              id: `copy-${one.id}`,
              label: `Copy as ${one.label}`,
              onSelect: () => void copy(one),
            })),
          )
        }
      >
        <span>{said ?? "Copy"}</span>
        {said === null && <ChevronDown className="size-3.5" aria-hidden />}
      </button>
      <span className="sr-only" role="status">
        {said}
      </span>
    </Fragment>
  );
}
