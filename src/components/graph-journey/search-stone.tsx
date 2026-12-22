/**
 * The stone that rises to answer (epic-journey-search, E05-REQ-16; EXPERIENCE.md › The search
 * stone): the river's large stone with a lantern on it instead of the flag, in the current stone's
 * place. It lists what was found, each with what matched and why (E05-REQ-06); a query's columns
 * stand on it as a table. What a drive supplies is React text (INV-12).
 */
import { ChevronDown, File as FileIcon, Info, X } from "lucide-react";
import { type KeyboardEvent, type MouseEvent, type ReactNode, useId } from "react";
import type {
  DomainVm,
  GraphRiverNodeVm,
  GraphRiverStoneVm,
  GraphSearchPartVm,
} from "@/lib/core/gen/operations";
import { cn } from "@/lib/utils";
import { type CypherPart, domainOf, driveKey, type SearchHit } from "./atlas";
import { DriveMark, NodeDrives } from "./drive-marks";
import { Chip } from "./finder";
import type { Rect } from "./layout";
import { awaited, namedFilters, nothingFound, whereFound } from "./search-bar";
import type { SearchQuestion } from "./search-question";
import { Lantern } from "./stone";
import { Boulder, FaceList, FaceRow, fileType } from "./stone-face";
import {
  CYPHER_ROWS,
  CYPHER_ROWS_UNDER,
  everywhere,
  narrowedBy,
  type SearchAnswer,
  type SearchOrder,
  SORTED_MOST,
} from "./use-search";

/** The search stone among the map's: no drive's node has this id. */
export const SEARCH_STONE = "journey-search";

/** The search stone as the map places and joins a stone. */
export const SEARCH_STONE_VM: GraphRiverStoneVm = {
  node: {
    id: SEARCH_STONE,
    kind: "Collection",
    title: "",
    link: "",
    priority: "normal",
    importance: null,
    date: null,
  },
  role: "current",
  bank: null,
  view: { mode: "records", rows: 0, sort: "order", stored: false },
  collections: 0,
  entries: 0,
  rows: [],
  hidden_nodes: 0,
  below_priority: 0,
  hidden_edges: 0,
  unfolded: false,
};

/** A collection that holds hits, and how many of those read so far. */
export interface FoundIn {
  node: GraphRiverNodeVm;
  count: number;
}

/**
 * Where most of `hits` are, for the bank: the collections that hold them, fullest first. Nothing
 * when they are all in one, or in none. The stone the person is on stands on the other bank already
 * (`here`), and the root holds everything: neither is offered.
 */
export function foundIn(
  hits: readonly SearchHit[],
  here: string,
  isRoot: (id: string) => boolean,
): FoundIn[] {
  const held = new Map<string, FoundIn>();
  for (const { placed } of hits) {
    const node = placed?.collection;
    if (node == null) continue;
    const one = held.get(node.id) ?? { node, count: 0 };
    one.count += 1;
    held.set(node.id, one);
  }
  if (held.size < 2) return [];
  return [...held.values()]
    .filter(({ node }) => node.id !== here && !isRoot(node.id))
    .sort((a, b) => b.count - a.count);
}

const ORDERS: { id: SearchOrder; label: string }[] = [
  { id: "best", label: "Best match" },
  { id: "newest", label: "Newest" },
  { id: "name", label: "Name" },
];

const PAGER = { next: "Next results", first: "Back to the first result" };

const idOf = (hit: SearchHit) => hit.id;
export const hitTitle = (hit: SearchHit) => hit.title.map((part) => part.text).join("");

/** Characters on one line of a passage, about. */
const LINE = 56;
/** A row's height before it is drawn: its two lines, and what its passage takes. */
function guess({ passage }: SearchHit): number {
  const long = passage.reduce((sum, part) => sum + part.text.length, 0);
  return long === 0 ? 64 : long > LINE ? 104 : 85;
}

const count = (n: number) => n.toLocaleString("en");

/** The words that name an answer: quoted, or what a query asks. */
export function answerTitle({ question }: SearchAnswer): string {
  if (question.how !== "cypher") return `“${question.text}”`;
  return question.sentence ?? question.text.split("\n", 1)[0];
}

function Marked({ parts }: { parts: readonly GraphSearchPartVm[] }) {
  return parts.map((part, at) =>
    part.hit ? (
      // biome-ignore lint/suspicious/noArrayIndexKey: a title's runs never move.
      <mark key={at}>{part.text}</mark>
    ) : (
      part.text
    ),
  );
}

/** Where a hit is, in words. */
export function hitPlace(hit: SearchHit): string {
  if (hit.file !== null) {
    return `${hit.file.folder === "" ? hit.drive.domain : hit.file.folder} — not on the map`;
  }
  const path = hit.placed?.path ?? [];
  // The root is every place's: only what is at the top is said to be in it.
  const below = path.slice(1).map((node) => node.title);
  return below.length === 0 ? hit.drive.domain : below.join(" › ");
}

export interface SearchStoneProps {
  answer: SearchAnswer;
  /** Something newer is asked and has not answered. */
  waiting: boolean;
  order: SearchOrder;
  onOrder(order: SearchOrder): void;
  /** The drives on the map. */
  drives: readonly DomainVm[];
  several: boolean;
  bounds: Rect;
  measure(): void;
  cutout: string;
  mixed: boolean;
  selected: string | null;
  /** How this host opens a file: in its window, over the map, or not at all. */
  windowsOpen: "desktop" | "mobile" | false;
  canOpen(hit: SearchHit): boolean;
  onPick(hit: SearchHit): void;
  onOpen(hit: SearchHit): void;
  onMenu(event: MouseEvent<HTMLElement>, hit: SearchHit): void;
  onMore(): void;
  onRetry(): void;
  /** Above the first row: back to the field. */
  onLeaveTop(): void;
  /** A result to bring into view and focus. */
  reveal: string | null;
  onRevealed(): void;
  /** Ask the same with other filters, or another way. */
  onAsk(question: SearchQuestion): void;
  /** What keeps this answer under a name (epic-journey-places). */
  keep?: ReactNode;
  /** What shows its new results alone, or all of them. */
  news?: ReactNode;
  /** The results that are new in a kept search since it was last looked at, by link. */
  fresh?: ReadonlySet<string>;
}

export function SearchStone(props: SearchStoneProps) {
  const { answer, waiting, drives, several, bounds, measure, windowsOpen, selected } = props;
  const { question } = answer;
  const heading = useId();
  const cypher = question.how === "cypher";
  const narrowed = narrowedBy(question);
  const filters = narrowed ? namedFilters(question, drives) : [];
  const none = answer.status === "ready" && answer.problem === null && answer.count === 0;
  return (
    <li
      className={cn(
        "journey-stone journey-stone-expanded journey-search-stone",
        props.mixed && "journey-stone-mixed",
      )}
      data-stone={SEARCH_STONE}
      data-place="river"
      style={bounds}
      data-placed=""
    >
      <Boulder cutout={props.cutout} />
      <Lantern />
      <section
        className="journey-face"
        aria-labelledby={heading}
        aria-busy={waiting}
        data-search-answer=""
        tabIndex={-1}
      >
        <div className="journey-face-summary">
          <div className="journey-face-topbar">
            <p className="journey-face-kicker">
              <span className="journey-found-dot" aria-hidden />
              <span>{foundLabel(answer)}</span>
              {answer.status === "ready" && answer.problem === null && (
                <>
                  <span aria-hidden>·</span>
                  <span className="journey-face-total">{foundTotal(answer)}</span>
                </>
              )}
            </p>
            {props.keep}
          </div>
          <div className="journey-found-head">
            <h3 id={heading} className="journey-found-title" title={answerTitle(answer)}>
              {answerTitle(answer)}
            </h3>
            {filters.length > 0 && (
              // biome-ignore lint/a11y/useSemanticElements: a group of filter toggles, not a form's fieldset.
              <div role="group" aria-label="Narrowed to" className="journey-found-filters">
                {filters.map(({ key, label, without }) => (
                  <Chip
                    key={key}
                    pressed
                    title={`Search without “${label}”`}
                    onClick={() => props.onAsk(without)}
                  >
                    {label}
                    <X className="size-3" aria-hidden />
                  </Chip>
                ))}
              </div>
            )}
            {props.news}
            {!cypher && answer.count > 0 && (
              <label className="journey-face-sort">
                <span className="sr-only">Order</span>
                <span>{ORDERS.find(({ id }) => id === props.order)?.label}</span>
                <ChevronDown className="size-3.5" aria-hidden />
                <select
                  aria-label="Order the results"
                  value={props.order}
                  onChange={(event) => props.onOrder(event.target.value as SearchOrder)}
                >
                  {ORDERS.map((one) => (
                    <option key={one.id} value={one.id}>
                      {one.label}
                    </option>
                  ))}
                </select>
              </label>
            )}
          </div>
        </div>
        <Notes answer={answer} order={props.order} onRetry={props.onRetry} />
        {none && (
          <div className="journey-face-empty">
            {!answer.nowhere && <p>{nothingFound(answer)}</p>}
            <p className="journey-found-next">
              {question.how === "words" && (
                <button
                  type="button"
                  className="journey-face-clear"
                  onClick={() => props.onAsk({ ...question, how: "meaning" })}
                >
                  Search by meaning
                </button>
              )}
              {narrowed && (
                <button
                  type="button"
                  className="journey-face-clear"
                  onClick={() => props.onAsk(everywhere(question))}
                >
                  Search everywhere
                </button>
              )}
            </p>
          </div>
        )}
        {answer.table !== null && answer.count > 0 && (
          <Table
            parts={answer.table}
            several={several}
            label={answerTitle(answer)}
            fresh={props.fresh}
          />
        )}
        {answer.hits.length > 0 && (
          <FaceList
            // Another question starts at its top; the same one read again stays where it is.
            key={JSON.stringify([question, props.order])}
            items={answer.hits}
            // A query's rows are not its nodes, and another order is made of the best alone.
            total={cypher || (answer.rest && !answer.more) ? answer.hits.length : answer.count}
            more={answer.more}
            failed={answer.status === "failed"}
            label="Search results"
            idOf={idOf}
            pitch={guess}
            startAt={0}
            onTop={NOTHING}
            onMore={props.onMore}
            onRetry={props.onRetry}
            onLeaveTop={props.onLeaveTop}
            reveal={props.reveal}
            onRevealed={props.onRevealed}
            pager={PAGER}
            measure={measure}
            renderRow={(hit) => (
              <Found
                hit={hit}
                several={several}
                selected={hit.id === selected}
                windowsOpen={windowsOpen}
                canOpen={props.canOpen(hit)}
                fresh={props.fresh?.has(hit.placed?.node.link ?? hit.file?.link ?? "") === true}
                onPick={() => props.onPick(hit)}
                onOpen={() => props.onOpen(hit)}
                onMenu={(event) => props.onMenu(event, hit)}
              />
            )}
          />
        )}
      </section>
    </li>
  );
}

const NOTHING = () => {};

function foundLabel({ question, index }: SearchAnswer): string {
  if (question.how === "cypher") return "Answer";
  return index?.words === "building" ? "Found so far" : "Found";
}

function foundTotal({ question, index, count: total, drives, nowhere }: SearchAnswer): string {
  if (nowhere) return "nothing yet";
  if (question.how === "cypher") return `${count(total)} ${total === 1 ? "row" : "rows"}`;
  if (index?.words === "building") return count(total);
  return total === 0 ? "nothing" : `${count(total)} ${whereFound(drives)}`;
}

/** Where a question goes that is under no folder. */
const wholeOf = ({ drives }: SearchQuestion): string =>
  drives === null ? "everywhere" : `all of ${drives.map(domainOf).join(" and ")}`;

/** What the person should know of an answer, each in one sentence. */
function Notes({
  answer,
  order,
  onRetry,
}: {
  answer: SearchAnswer;
  order: SearchOrder;
  onRetry(): void;
}) {
  const { question, index, problem, partial, error, truncated, away, gone } = answer;
  const said = [
    ...(gone === null
      ? []
      : [`The folder “${gone.title}” is gone, so ${wholeOf(question)} was searched instead.`]),
    ...(problem === null ? [] : [problem.message]),
    ...(away.length === 0 ? [] : [awaited(away)]),
    ...(index?.words === "building"
      ? [
          `Reading the files: ${count(index.indexed)} of ${count(index.total)}. Results grow as it goes.`,
        ]
      : []),
    ...(index?.meaning === "absent" && question.how !== "words"
      ? ["Searching by words only: this device has no meaning model."]
      : []),
    ...(!truncated
      ? []
      : question.under === null
        ? [`The first ${CYPHER_ROWS} rows. Add LIMIT or narrow it.`]
        : [`Among the first ${count(CYPHER_ROWS_UNDER)} rows.`]),
    ...(order !== "best" && answer.rest && !answer.more
      ? [
          `The ${count(SORTED_MOST)} best matches, ${order === "newest" ? "the newest first" : "by name"}.`,
        ]
      : []),
  ];
  const failure = error ?? partial;
  return (
    <>
      {failure !== null && (
        <div className="journey-face-notice" role="alert">
          <span>{failure}</span>
          <button type="button" className="journey-face-clear" onClick={onRetry}>
            Retry
          </button>
        </div>
      )}
      {said.map((sentence) => (
        <p key={sentence} className="journey-found-note" role="status">
          {sentence}
        </p>
      ))}
    </>
  );
}

function Found({
  hit,
  several,
  selected,
  windowsOpen,
  canOpen,
  fresh,
  onPick,
  onOpen,
  onMenu,
}: {
  hit: SearchHit;
  several: boolean;
  selected: boolean;
  windowsOpen: "desktop" | "mobile" | false;
  canOpen: boolean;
  fresh: boolean;
  onPick(): void;
  onOpen(): void;
  onMenu(event: MouseEvent<HTMLElement>): void;
}) {
  const [name, more] = [useId(), useId()];
  const { placed, file, reasons } = hit;
  const title = hitTitle(hit);
  const collection = placed?.node.kind === "Collection";
  const { Icon, tone } = fileType({ title, collection, extension: placed?.fileExtension });
  return (
    <FaceRow
      id={hit.id}
      of={SEARCH_STONE}
      tone={tone}
      selected={selected}
      className="journey-found"
      labelledBy={name}
      describedBy={more}
      onPick={onPick}
      onOpen={!collection && canOpen ? onOpen : undefined}
      onContextMenu={onMenu}
      action={
        collection
          ? { enter: true, label: `Enter ${title}`, title: `Enter ${title}`, run: onOpen }
          : canOpen
            ? {
                enter: false,
                label: `Open ${title}${windowsOpen === "desktop" && file === null ? " in window" : ""}`,
                title: `Open ${title}`,
                run: onOpen,
              }
            : null
      }
    >
      <Icon className="journey-face-row-icon" aria-hidden />
      <span id={name} className="journey-found-name">
        <Marked parts={hit.title} />
        {fresh && (
          <span className="place-row-new journey-found-new">
            <span className="sr-only">, new</span>
          </span>
        )}
      </span>
      <span className="journey-found-end">
        {reasons.length > 0 && (
          <span
            className="journey-found-why"
            data-reason={reasons[0]}
            title={`Matched by ${reasons.join(", ")}`}
          >
            {reasons[0]}
          </span>
        )}
        {several &&
          (placed === null ? (
            <span className="journey-drive-marks">
              <DriveMark drive={hit.drive} />
            </span>
          ) : (
            <NodeDrives id={placed.node.id} />
          ))}
      </span>
      <span id={more} className="journey-found-more">
        {hit.passage.length > 0 && (
          <span className="journey-found-passage">
            <Marked parts={hit.passage} />
          </span>
        )}
        <span className="journey-found-path">{hitPlace(hit)}</span>
        {reasons.length > 0 && <span className="sr-only">, matched by {reasons.join(", ")}</span>}
        {several && placed === null && <span className="sr-only">, in {hit.drive.domain}</span>}
      </span>
    </FaceRow>
  );
}

/** A query's columns, plain: its nodes act and it is copied in the epic's story 8. */
function Table({
  parts,
  several,
  label,
  fresh,
}: {
  parts: readonly CypherPart[];
  several: boolean;
  label: string;
  /** The nodes that are new in a kept search: their rows are marked as a list's are. */
  fresh: ReadonlySet<string> | undefined;
}) {
  return (
    // biome-ignore lint/a11y/noNoninteractiveTabindex: what scrolls is reached by keyboard.
    <section className="journey-found-table" aria-label={label} tabIndex={0} onKeyDown={scrollKeys}>
      {parts.map(({ drive, columns, rows }) => (
        <table key={driveKey(drive)}>
          {several && (
            <caption>
              <DriveMark drive={drive} /> {drive.domain}
            </caption>
          )}
          <thead>
            <tr>
              {columns.map((column) => (
                <th key={column} scope="col">
                  {column}
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {rows.map((row, at) => (
              // biome-ignore lint/suspicious/noArrayIndexKey: a query's rows have no id and never move.
              <tr key={at}>
                {row.map((cell, column) => (
                  <td key={columns[column]} data-kind={cell.kind}>
                    {cell.text}
                    {cell.nodes.some(({ node }) => fresh?.has(node.link)) && (
                      <span className="place-row-new journey-found-new">
                        <span className="sr-only">, new</span>
                      </span>
                    )}
                  </td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
      ))}
    </section>
  );
}

/** The arrows scroll the table here, and never walk the map. */
function scrollKeys(event: KeyboardEvent<HTMLElement>) {
  if (event.key.startsWith("Arrow") || event.key.startsWith("Page")) event.stopPropagation();
}

/**
 * The inspector on a file that is not on the map: there is no node to read or edit, so it says what
 * the index knows of the file, and opens it.
 */
export function FileInspector({
  hit,
  canOpen,
  onOpen,
  onClose,
}: {
  hit: SearchHit;
  canOpen: boolean;
  onOpen(): void;
  onClose(): void;
}) {
  const heading = useId();
  return (
    <aside
      className="journey-water-inspector"
      data-expanded="false"
      aria-labelledby={heading}
      onKeyDown={(event) => {
        if (event.defaultPrevented || event.ctrlKey || event.metaKey || event.altKey) return;
        if (event.key !== "Escape" && event.key.toLowerCase() !== "i") return;
        event.preventDefault();
        onClose();
      }}
    >
      <div className="journey-water-inner">
        <header className="journey-water-head">
          <h2 className="journey-water-eyebrow">
            <Info className="size-3.5" aria-hidden />
            <span id={heading}>Inspector</span>
            <span className="journey-water-dot-sep" aria-hidden>
              ·
            </span>
            <span className="journey-water-cat">Not on the map</span>
          </h2>
          <span className="journey-water-rule" aria-hidden />
          <div className="journey-water-head-actions">
            {canOpen && (
              <button type="button" className="journey-water-btn" onClick={onOpen}>
                Open
              </button>
            )}
            <button
              type="button"
              data-fold=""
              className="journey-water-btn"
              aria-label="Close inspector"
              onClick={onClose}
            >
              <X className="size-3.5" aria-hidden />
            </button>
          </div>
        </header>
        <div className="journey-water-summary">
          <div className="journey-water-identity">
            <div className="journey-water-subject">
              <span className="journey-water-icon" aria-hidden>
                <FileIcon className="size-5" />
              </span>
              <div className="min-w-0">
                <h3 className="journey-water-title" title={hitTitle(hit)}>
                  {hitTitle(hit)}
                </h3>
                <p className="journey-water-sub">
                  {[hit.drive.domain, hit.file?.folder].filter((part) => part).join(" · ")}
                </p>
              </div>
            </div>
          </div>
          <div className="journey-water-detail">
            <span className="journey-water-label">Properties and links</span>
            <p className="journey-water-prose">None. Only what is on the map has them.</p>
          </div>
        </div>
      </div>
    </aside>
  );
}
