/**
 * The stone that rises to answer (epic-journey-search, E05-REQ-16; EXPERIENCE.md › The search
 * stone): the river's large stone with a lantern on it instead of the flag, in the current stone's
 * place. It lists what was found, each with what matched and why (E05-REQ-06); a query's columns
 * stand on it as a table, which is loaded for them (`answer-table.tsx`). What a drive supplies is
 * React text (INV-12).
 *
 * It comes with the first search (`SEARCH_ANSWER` in `pressed.ts`): the map imports nothing from here.
 */
import { ArrowUpRight, ChevronDown, File as FileIcon, Info, X } from "lucide-react";
import {
  type ComponentType,
  type KeyboardEvent,
  lazy,
  type MouseEvent,
  type ReactNode,
  Suspense,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
} from "react";
import type {
  DomainVm,
  GraphRiverEdgeVm,
  GraphRiverNodeVm,
  GraphSearchPartVm,
} from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { cn } from "@/lib/utils";
import type { AnswerCopyProps, AnswerTools } from "./answer-table";
import { type CypherApart, domainOf, type FinderHit, type SearchHit } from "./atlas";
import { useCame } from "./came";
import { Chip } from "./chips";
import type { RiverMenuEntry } from "./context-menu";
import { DriveMark, NodeDrives, useNodeDrives } from "./drive-marks";
import { underWay } from "./heard";
import type { KeyAction, Landscape, PlacedStone, Rect } from "./layout";
import { namedFilters } from "./named-filters";
import { openNodeWindow } from "./new-window";
import type { FileOpenMode } from "./open-file-mode";
import type { Pin, PlacesChange, SavedSearch } from "./places/contract";
import { KeepSearch } from "./places/keep-search";
import { linkOf } from "./places/kept-search";
import { newSearch } from "./places/kept-search-stone";
import { type PressedRowProps, usePressedRow } from "./pressed-row";
import { ReferenceMark, type Referring } from "./reference";
import { FOUND_IN } from "./river-edges";
import { answerTitle, type FoundIn, hitTitle, SEARCH_STONE, SEARCH_STONE_VM } from "./search-found";
import { NO_QUESTION, type SearchQuestion } from "./search-question";
import type { JourneyShell } from "./shell-port";
import { Lantern } from "./stone";
import { Boulder, FaceList, FaceRow, fileType } from "./stone-face";
import { type AnswerCut, type SearchAnswer, type SearchOrder, SORTED_MOST } from "./use-search";

/** What keeps the answer under a name stands on this stone alone: it comes with it. */
export { limits } from "./named-filters";
export { FreshSwitch } from "./places/fresh-switch";
export { readOnStone } from "./places/kept-search-stone";
export { KeepSearch };

/** Whether a filter set on the bar narrows `question`. */
function narrowedBy(question: SearchQuestion): boolean {
  return (
    question.drives !== null ||
    question.under !== null ||
    question.kind !== null ||
    question.priorities.length > 0 ||
    question.tags.length > 0 ||
    (question.excludedTags?.length ?? 0) > 0 ||
    question.properties.length > 0
  );
}

/** `question` with no filter: everywhere. */
const everywhere = ({ text, how, sentence }: SearchQuestion): SearchQuestion => ({
  ...NO_QUESTION,
  text,
  how,
  sentence,
});

/** Order search hits for non-default sort orders chosen on the search stone. */
export function ordered(hits: readonly SearchHit[], order: SearchOrder): readonly SearchHit[] {
  if (order === "best") return hits;
  const date = (hit: SearchHit) => hit.placed?.node.date ?? "";
  return [...hits].sort((a, b) =>
    order === "newest"
      ? // One with no date is the oldest.
        date(a) < date(b)
        ? 1
        : date(a) > date(b)
          ? -1
          : 0
      : hitTitle(a).localeCompare(hitTitle(b), undefined, { numeric: true, sensitivity: "base" }),
  );
}

const isThere = (hit: SearchHit | null): hit is SearchHit => hit !== null;

/** An answer narrowed to what is new in it (epic-journey-places, E06-REQ-31). */
export function narrowFresh(answer: SearchAnswer, links: ReadonlySet<string>): SearchAnswer {
  const isNew = (hit: SearchHit | null) => hit !== null && links.has(linkOf(hit) ?? "");
  // A row of a table is new with any thing in it that is, and all in it can be opened.
  const table = answer.table?.map((part) => ({
    ...part,
    rows: part.rows.filter((row) => row.some((cell) => cell.hits.some(isNew))),
  }));
  const hits =
    table === undefined
      ? answer.hits.filter(isNew)
      : table.flatMap(({ rows }) => rows.flat().flatMap((cell) => cell.hits.filter(isThere)));
  return {
    ...answer,
    hits,
    about: table === undefined ? hits : hits.filter(isNew),
    table: table?.filter(({ rows }) => rows.length > 0) ?? null,
    // A table counts its rows, and one new node may stand in several. Of a drive that is still
    // searched there is none to see yet.
    count:
      table?.reduce((sum, { rows }) => sum + rows.length, 0) ??
      (answer.slow.length > 0 ? hits.length : links.size),
    drives: [...new Set(hits.map(({ drive }) => drive.domain))],
    more: false,
    rest: false,
  };
}

/** Build the Keep-search control for a standing answer stone. */
export function keepSearchControl(
  question: SearchQuestion,
  keptHere: SavedSearch | null,
  held: (pin: Pin) => unknown,
  change: (change: PlacesChange) => unknown,
  togglePin: (what: { pin: Pin; title: string }) => Promise<unknown>,
) {
  return (
    <KeepSearch
      question={question}
      kept={keptHere}
      pinned={keptHere !== null && held({ kind: "search", id: keptHere.id }) !== null}
      onKeep={(name) => change({ kind: "keepSearch", search: newSearch(question, name) })}
      onForget={() =>
        keptHere === null ? null : change({ kind: "forgetSearch", id: keptHere.id })
      }
      onPin={() => {
        if (keptHere !== null) {
          void togglePin({ pin: { kind: "search", id: keptHere.id }, title: keptHere.name });
        }
        return null;
      }}
    />
  );
}

const pluralRows = (count: number, one: string, many: string) =>
  `${count.toLocaleString("en")} ${count === 1 ? one : many}`;

/** Where something was found: the drive when it is one, else how many. */
export function whereFound(drives: readonly string[]): string {
  return drives.length === 1 ? `in ${drives[0]}` : `in ${drives.length} drives`;
}

/** A sentence of the Cypher engine's: the words of a query it puts in backticks, in quotes. */
export const quoted = (sentence: string): string => sentence.replace(/`([^`]+)`/g, "“$1”");

/** Which drives are waited for. */
export function awaited(away: readonly string[]): string {
  return `${away.join(" and ")} ${away.length === 1 ? "is" : "are"} not on this device yet.`;
}

/** How many were found, or that there are more than were counted. */
export const counted = ({ count, beyond }: Pick<SearchAnswer, "count" | "beyond">): string =>
  `${beyond ? "more than " : ""}${count.toLocaleString("en")}`;

/** What an answer with nothing in it says. */
export function nothingFound({ question: { how } }: SearchAnswer): string {
  if (how === "cypher") return "The query ran and matched nothing.";
  return how === "words" ? "No file has these words." : "Nothing says or means this.";
}

/** The answer in one sentence, for a person who does not see the stone. */
export function announced(answer: SearchAnswer | null): string {
  if (answer === null) return "";
  if (answer.status === "failed") return answer.error ?? "";
  if (answer.problem !== null) return quoted(answer.problem.message);
  // Else the stone's own sentences say it.
  if (answer.nowhere) return answer.away.length === 0 ? "" : awaited(answer.away);
  if (answer.count === 0) return nothingFound(answer);
  const far = answer.slow.length === 0 ? "" : " so far";
  if (answer.question.how === "cypher") return pluralRows(answer.count, "row", "rows") + far;
  return `${counted(answer)} found${far} ${whereFound(answer.drives)}`;
}

const ORDERS: { id: SearchOrder; label: string }[] = [
  { id: "best", label: "Best match" },
  { id: "newest", label: "Newest" },
  { id: "name", label: "Name" },
];

const PAGER = { next: "Next results", first: "Back to the first result" };

/** The menu that copies a table. */
const COPY_MENU = "Copy the answer";

const idOf = (hit: SearchHit) => hit.id;

/** Characters on one line of a passage, about. */
const LINE = 56;
/** A row's height before it is drawn: its two lines, and what its passage takes. */
function guess({ passage }: SearchHit): number {
  const long = passage.reduce((sum, part) => sum + part.text.length, 0);
  return long === 0 ? 64 : long > LINE ? 104 : 85;
}

const count = (n: number) => n.toLocaleString("en");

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

/**
 * The drives of `domains` a hit is in, for whoever does not see their marks; nothing of the one that
 * {@link hitPlace} has said already, where that is all there is to say of the place.
 */
function hitDrives(hit: SearchHit, domains: readonly string[]): string | null {
  const said = hit.file !== null ? hit.file.folder === "" : (hit.placed?.path.length ?? 0) < 2;
  const rest = [...new Set(domains)].filter((domain) => !said || domain !== hit.drive.domain);
  return rest.length === 0 ? null : `, ${said ? "and " : ""}in ${rest.join(" and ")}`;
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
  /** Open a menu under a button of the stone's own, or close it again; and which one is open. */
  onButtonMenu(button: HTMLButtonElement, label: string, entries: RiverMenuEntry[]): void;
  menuOpen: string | null;
}

export function SearchStone(props: SearchStoneProps) {
  const { answer, waiting, drives, several, bounds, measure, windowsOpen, selected } = props;
  const { question } = answer;
  const { fresh } = props;
  // The table marks a thing by its id on the map; what is new is known by its link.
  const freshIds = useMemo(
    () =>
      new Set(
        answer.table === null || fresh === undefined
          ? []
          : answer.hits.flatMap((hit) => (fresh.has(hitLink(hit)) ? [hit.id] : [])),
      ),
    [answer, fresh],
  );
  const heading = useId();
  const cypher = question.how === "cypher";
  const narrowed = narrowedBy(question);
  const filters = narrowed ? namedFilters(question, drives) : [];
  // A row that is not among what some drives found may come with the rest: it is waited for.
  const { reveal } = props;
  const later = reveal !== null && !answer.hits.some(({ id }) => id === reveal);
  const revealed = answer.slow.length > 0 && later ? null : reveal;
  const none =
    answer.status === "ready" &&
    answer.problem === null &&
    answer.count === 0 &&
    answer.slow.length === 0;
  const li = useRef<HTMLLIElement>(null);
  useCame(li);
  return (
    <li
      ref={li}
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
        aria-busy={waiting || answer.slow.length > 0}
        data-search-answer=""
        data-titled={!cypher ? undefined : question.sentence === null ? "code" : "sentence"}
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
                {filters.map(({ key, label, excluded, without }) => (
                  <Chip
                    key={key}
                    pressed
                    excluded={excluded}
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
            {answer.table !== null && answer.count > 0 && (
              <Suspense>
                <AnswerCopy
                  parts={answer.table}
                  open={props.menuOpen === COPY_MENU}
                  onMenu={(button, entries) => props.onButtonMenu(button, COPY_MENU, entries)}
                />
              </Suspense>
            )}
          </div>
        </div>
        <Notes answer={answer} order={props.order} onRetry={props.onRetry} />
        <Reading words={answer.index?.words ?? null} />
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
          <Suspense fallback={<div className="journey-answer-coming" />}>
            <AnswerTable
              // Another question starts at its top; the same one read again stays where it is.
              key={JSON.stringify(question)}
              parts={answer.table}
              tools={TOOLS}
              picked={selected}
              canOpen={props.canOpen}
              onPick={props.onPick}
              onOpen={props.onOpen}
              onMenu={props.onMenu}
              onLeaveTop={props.onLeaveTop}
              reveal={revealed}
              onRevealed={props.onRevealed}
              fresh={freshIds}
            />
          </Suspense>
        )}
        {answer.table === null && answer.hits.length > 0 && (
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
            reveal={revealed}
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
                fresh={fresh?.has(hitLink(hit)) === true}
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

/** The keeper link of a result, on the map or not. */
const hitLink = (hit: SearchHit): string => hit.placed?.node.link ?? hit.file?.link ?? "";

/** Where a table would stand, had its part of keeper come. */
function NoTable() {
  return (
    <p className="journey-face-empty" role="alert">
      keeper could not draw this answer here.
    </p>
  );
}
/** What a table draws its things with, as the list here does. */
const TOOLS: AnswerTools = {
  of: SEARCH_STONE,
  fileType,
  DriveMark,
  ReferenceMark,
  Arrow: ArrowUpRight,
  placeOf: hitPlace,
};
const NoCopy = (_: AnswerCopyProps) => null;
/** What draws a table. Nobody waits for it but who asks a query. */
const loadAnswerTable = () => import("./answer-table");
const AnswerTable = lazy(() => loadAnswerTable().catch(() => ({ default: NoTable })));
const AnswerCopy = lazy<ComponentType<AnswerCopyProps>>(async () => {
  try {
    return { default: (await loadAnswerTable()).AnswerCopy };
  } catch {
    return { default: NoCopy };
  }
});

function foundLabel({ question, index, slow }: SearchAnswer): string {
  const some = slow.length > 0;
  if (question.how === "cypher") return some ? "Answer so far" : "Answer";
  return some || index?.words === "building" ? "Found so far" : "Found";
}

function foundTotal(answer: SearchAnswer): string {
  const { question, index, count: total, drives, nowhere, slow } = answer;
  if (nowhere || (total === 0 && slow.length > 0)) return "nothing yet";
  if (question.how === "cypher") return `${count(total)} ${total === 1 ? "row" : "rows"}`;
  if (index?.words === "building") return counted(answer);
  return total === 0 ? "nothing" : `${counted(answer)} ${whereFound(drives)}`;
}

const both = (all: readonly string[]) => all.join(" and ");

/** Which rows these are, of an answer with more. */
function cutShort({ rows, all }: AnswerCut, narrowed: boolean): string {
  const many = (n: number) => (n === 1 ? "row" : `${count(n)} rows`);
  const most = rows.reduce((most, one) => Math.max(most, one.rows), 0);
  if (narrowed) return `Among the first ${many(most)}.`;
  const of = both(rows.map(({ domain }) => domain));
  const which = !rows.every((one) => one.rows === most)
    ? both(rows.map((one) => `${many(one.rows)} of ${one.domain}`))
    : !all
      ? `${many(most)} of ${of}`
      : rows.length > 1
        ? `${many(most)} of each drive`
        : many(most);
  return `The first ${which}. Add LIMIT or narrow it.`;
}

/** The drives that did not answer a query others did: those that lack a name in one line, any other each with why. */
function toldApart(apart: readonly CypherApart[]): string[] {
  const names = new Map<string, string[]>();
  for (const { domain, lacks } of apart) {
    if (lacks !== null) names.set(lacks, [...(names.get(lacks) ?? []), domain]);
  }
  const lacking = [...names].map(
    ([name, drives]) => `${both(drives)} ${drives.length === 1 ? "has" : "have"} no “${name}”`,
  );
  return [
    ...(lacking.length === 0 ? [] : [`${lacking.join(", ")}.`]),
    ...apart.flatMap((one) => (one.lacks !== null || one.again ? [] : saidBy(one))),
  ];
}

/** What a drive says of itself, with its name. */
const saidBy = ({ domain, why }: CypherApart): string =>
  quoted(why.includes(domain) ? why : `${domain}: ${why}`);

/** Where a question goes that is under no folder. */
const wholeOf = ({ drives }: SearchQuestion): string =>
  drives === null ? "everywhere" : `all of ${both(drives.map(domainOf))}`;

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
  const { question, index, problem, partial, error, cut, apart, slow, away, gone, notes } = answer;
  const said = [
    ...(gone === null
      ? []
      : [`The folder “${gone.title}” is gone, so ${wholeOf(question)} was searched instead.`]),
    ...(problem === null ? [] : [quoted(problem.message)]),
    ...(slow.length === 0 ? [] : [`Still searching ${both(slow)}.`]),
    ...(away.length === 0 ? [] : [awaited(away)]),
    ...(index?.problem == null ? [] : [index.problem]),
    ...(index?.meaning === "absent" && index.problem == null && question.how !== "words"
      ? ["Searching by words only: this device has no meaning model."]
      : []),
    // Until then a question may find by its words alone what it also means.
    ...(index?.meaning === "building" && index.words !== "building" && question.how !== "words"
      ? ["Meanings are still being read, so more may be found soon."]
      : []),
    ...notes,
    ...(cut === null ? [] : [cutShort(cut, question.under !== null)]),
    ...toldApart(apart),
    ...(order !== "best" && answer.rest && !answer.more
      ? [
          `The ${count(SORTED_MOST)} best matches, ${order === "newest" ? "the newest first" : "by name"}.`,
        ]
      : []),
  ];
  // What may be answered when it is asked again.
  const failures = [error ?? partial, ...apart.filter(({ again }) => again).map(saidBy)].filter(
    (one) => one !== null,
  );
  return (
    <>
      {failures.length > 0 && (
        <div className="journey-face-notice" role="alert">
          <span>{failures.join(" ")}</span>
          <button type="button" className="journey-face-clear" onClick={onRetry}>
            Retry
          </button>
        </div>
      )}
      {/* It counts on every few seconds: for the eye alone, `Reading` says it once. */}
      {index?.words === "building" && (
        <p className="journey-found-note">
          Reading the files: {count(index.indexed)} of {count(index.total)}. Results grow as it
          goes.
        </p>
      )}
      {said.map((sentence) => (
        <p key={sentence} className="journey-found-note" role="status">
          {sentence}
        </p>
      ))}
    </>
  );
}

const STILL_READING = "keeper is still reading the files. Results grow as it goes.";

/**
 * Says aloud that the files are still being read, once, and once that they all were. What a reading
 * that failed knows of it is nothing: it stays as it was.
 */
function Reading({ words }: { words: string | null }) {
  const [said, setSaid] = useState("");
  useEffect(() => {
    if (words === null) return;
    // Said after it is drawn: what a live region holds as it comes is not heard everywhere.
    setSaid((held) => {
      if (words === "building") return STILL_READING;
      return held !== "" && words === "ready" ? "All files are read." : "";
    });
  }, [words]);
  return (
    <p className="sr-only" role="status">
      {said}
    </p>
  );
}

/** A file that has no node: it was found by the drive's own row of it. */
const FILE: Referring = { kind: "Resource", stands_for: "file" };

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
  const { Icon, tone } = fileType({
    title,
    collection,
    extension: placed?.fileExtension,
    source: placed?.node.source,
  });
  const held = useNodeDrives(placed?.node.id ?? null);
  const drives = placed === null ? [hit.drive] : held;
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
                label: `Open ${title}${windowsOpen === "desktop" && file === null && placed?.node.source === undefined ? " in window" : ""}`,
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
        {reasons.length > 0 && <span className="sr-only">Matched by {reasons.join(", ")}.</span>}
        <span className="journey-found-where">
          <span className="journey-found-path">{hitPlace(hit)}</span>
          <ReferenceMark node={placed?.node ?? FILE} />
        </span>
        {several && (
          <span className="sr-only">
            {hitDrives(
              hit,
              drives.map(({ domain }) => domain),
            )}
          </span>
        )}
      </span>
    </FaceRow>
  );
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
  ...row
}: PressedRowProps & {
  hit: SearchHit;
  canOpen: boolean;
  onOpen(): void;
  onClose(): void;
}) {
  const heading = useId();
  usePressedRow(row, onClose);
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

const logFoundOpen = logFailure("journey.river");

export interface FoundOpenHost {
  frameFocus: string;
  shell: JourneyShell | undefined;
  leaveFilter(): void;
  uncover(drives: readonly DomainVm[]): void;
  offAnswer(id: string): void;
  pick(hit: FinderHit): void;
  pickFound(id: string): void;
  openViewer(
    target?: GraphRiverNodeVm,
    leafPath?: readonly GraphRiverNodeVm[],
    mode?: FileOpenMode,
  ): void;
  /** Says on its row that the press was heard, until what is handed back is called. */
  hears(id: string): () => void;
  setRefusal(sentence: string | null): void;
}

export function openFoundHit(hit: SearchHit, host: FoundOpenHost): void {
  if (hit.placed?.node.kind === "Collection") {
    host.leaveFilter();
    host.uncover([hit.drive]);
    // The search ends when its stone is reached.
    if (hit.placed.node.id === host.frameFocus) host.offAnswer(hit.id);
    else host.pick(hit.placed);
  } else if (hit.placed !== null) {
    host.pickFound(hit.id);
    host.openViewer(hit.placed.node, hit.placed.path);
  } else if (hit.file !== null) {
    host.pickFound(hit.id);
    const title = hitTitle(hit);
    const refused = `keeper could not open ${title} here.`;
    const opening = host.shell?.openLink?.(hit.file.link);
    if (opening === undefined) return;
    // It is looked for in the drives first, folder by folder.
    void underWay(opening)
      .finally(host.hears(hit.id))
      .then(
        (opened) => host.setRefusal(opened ? null : refused),
        (error: unknown) => {
          logFoundOpen(error);
          host.setRefusal(refused);
        },
      );
  }
}

export interface FoundKeyHost {
  picked: SearchHit | null;
  windowsOpen: boolean;
  inspectorOpen: boolean;
  frameFocus: string | undefined;
  openWindow: JourneyShell["openWindow"];
  canOpen(node: GraphRiverNodeVm | null | undefined): boolean;
  canOpenFound(hit: SearchHit): boolean;
  openFound(hit: SearchHit): void;
  setPickedId(id: string): void;
  openViewer(
    target?: GraphRiverNodeVm,
    leafPath?: readonly GraphRiverNodeVm[],
    mode?: FileOpenMode,
  ): void;
  newWindow(id?: string): void;
  inspectFound(hit: SearchHit): void;
  endSearch(): void;
  focusFound(): void;
  setInspector(open: boolean): void;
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

/** Placement of the search answer stone and where most hits were found on the right bank. */
export function searchPlacement(
  waiting: readonly PlacedStone[],
  holding: readonly FoundIn[],
  slotCount: number,
  landscape: Pick<Landscape, "river" | "right">,
) {
  const banked = holding.slice(0, slotCount);
  return {
    placed: [
      { stone: SEARCH_STONE_VM, place: "river" as const, slot: landscape.river },
      ...waiting,
      ...banked.map(({ node }, i) => ({
        stone: { ...SEARCH_STONE_VM, node, role: "child" as const, bank: SEARCH_STONE },
        place: "right" as const,
        slot: landscape.right[i],
      })),
    ],
    effectiveBank: undefined,
    effectiveEdges: banked.map(
      ({ node }): GraphRiverEdgeVm => ({
        id: `${FOUND_IN}:${node.id}`,
        relation: FOUND_IN,
        from: SEARCH_STONE,
        to: node.id,
        from_stone: SEARCH_STONE,
        to_stone: node.id,
      }),
    ),
    maxScrollOffset: 0,
    currentScrollOffset: 0,
  };
}

/** Restore focus target when closing the inspector over a picked search result. */
export function searchInspectorCloseTarget(
  map: HTMLElement | null,
  pickedId: string,
  cellsAt: ReadonlyMap<string, string>,
  setRevealFound: (id: string | null) => void,
): string | null {
  const row = `[data-row="${CSS.escape(pickedId)}"]`;
  if (map?.querySelector(row) === null) {
    setRevealFound(pickedId);
    return null;
  }
  const at = cellsAt.get(pickedId);
  const cell = at === undefined ? null : `${row}[data-at="${at}"]`;
  return cell !== null && map?.querySelector(cell) != null ? cell : row;
}

/** "9 found here"; "9+" while not all of the answer is read. */
export function foundNote(
  holding: readonly { node: GraphRiverNodeVm; count: number }[],
  id: string,
  rest: boolean,
): string {
  const count = holding.find(({ node }) => node.id === id)?.count ?? 0;
  return `${count}${rest ? "+" : ""} found here`;
}

const FIRST_FOUND = `[data-index="0"] [data-row-of="${SEARCH_STONE}"]`;
const FOUND_STONE = "[data-search-answer]";

/** First focusable target on the standing search stone, or `null` when none stands. */
export function foundTarget(map: HTMLElement | null, top: string | null) {
  const answer = map?.querySelector<HTMLElement>(FOUND_STONE) ?? null;
  if (answer === null) return null;
  const first = answer.querySelector<HTMLElement>(FIRST_FOUND);
  const list = answer.querySelector<HTMLElement>(".journey-face-scroller");
  const table = answer.querySelector<HTMLElement>("[data-answer-table]");
  const scroll = table === null && first === null && top !== null;
  return {
    list,
    table,
    scroll,
    target: scroll
      ? list === null
        ? answer
        : null
      : (first ?? table?.querySelector<HTMLElement>("[data-row]") ?? table ?? answer),
  };
}

/** Focus the first result, or the search stone when it lists none; whether one stands. */
export function focusFoundOn(
  map: HTMLElement | null,
  top: string | null,
  setRevealFound: (id: string | null) => void,
): boolean {
  const at = foundTarget(map, top);
  if (at === null) return false;
  if (at.scroll) {
    at.target?.focus({ preventScroll: true });
    setRevealFound(top);
    return true;
  }
  for (const one of [at.list, at.table]) if (one !== null) one.scrollTop = 0;
  at.target?.focus({ preventScroll: true });
  return true;
}

/** Restore focus after a background search tick removes or reorders the focused result. */
export function focusAfterSearchTick(
  map: HTMLElement | null,
  focused: string | null,
  found: SearchAnswer | null,
  was: SearchAnswer | null,
  prevOrder: SearchOrder,
  order: SearchOrder,
  focusFound: () => void,
  focusBar: () => void,
  setRevealFound: (id: string | null) => void,
): void {
  if (focused === null || found === null || was?.question !== found.question) return;
  if (document.activeElement !== document.body) return;
  if (order !== prevOrder) {
    focusFound();
    return;
  }
  const has = (id: string) => found.hits.some((hit) => hit.id === id);
  if (has(focused)) {
    setRevealFound(focused);
    return;
  }
  const at = was.hits.findIndex(({ id }) => id === focused);
  const next = was.hits.slice(at + 1).find(({ id }) => has(id));
  if (next === undefined) {
    focusBar();
    return;
  }
  const row = map?.querySelector<HTMLElement>(`[data-row="${CSS.escape(next.id)}"]`);
  if (row == null) setRevealFound(next.id);
  else row.focus();
}

/** Travel to the collection holding a search hit and select it there. */
export function showFoundOnMap(
  hit: FinderHit,
  drive: DomainVm,
  host: {
    frameFocus: string;
    leave(through: string | null): void;
    toMap(holder: string | null): void;
    leaveFilter(): void;
    uncover(drives: readonly DomainVm[]): void;
    clearIncoming(): void;
    select(next: {
      id: string;
      holder: string | null;
      node: GraphRiverNodeVm;
      path: readonly GraphRiverNodeVm[];
    }): void;
    reveal(id: string): void;
    endSearch(): void;
    travel(to: string, depth: number): void;
  },
): void {
  const holder = hit.collection?.id ?? null;
  host.leave(hit.node.id);
  host.toMap(holder);
  host.leaveFilter();
  host.uncover([drive]);
  host.clearIncoming();
  host.select({ id: hit.node.id, holder, node: hit.node, path: hit.path });
  host.reveal(hit.node.id);
  if (holder === null || holder === host.frameFocus) host.endSearch();
  else host.travel(holder, Math.max(hit.path.length, 1));
}

/** A key on the map while an answer stands; whether it was the search's. */
export function onFoundKey(
  event: KeyboardEvent<HTMLElement>,
  key: KeyAction["type"],
  target: HTMLElement,
  hit: SearchHit | undefined,
  host: FoundKeyHost,
): boolean {
  switch (key) {
    case "open":
      // On a stone or the arrow at a row's end, Enter presses it.
      if (hit === undefined || target.dataset.row === undefined) return true;
      event.preventDefault();
      if (hit.placed?.node.kind === "Collection" || host.canOpenFound(hit)) host.openFound(hit);
      else host.setPickedId(hit.id);
      return true;
    case "new-window": {
      event.preventDefault();
      const on = target.dataset.stoneButton;
      const one = hit ?? (on === undefined ? host.picked : null);
      if (one == null) {
        // The stone it is on, or nothing: what is selected on the map is not seen now.
        if (on !== undefined && host.windowsOpen) host.newWindow(on);
      } else if (one.placed?.node.kind !== "Collection") {
        if (
          one.placed != null &&
          one.placed.node.source === undefined &&
          host.canOpen(one.placed.node)
        ) {
          host.setPickedId(one.id);
          host.openViewer(one.placed.node, one.placed.path, "window");
        } else if (host.canOpenFound(one)) host.openFound(one);
      } else if (host.windowsOpen) void openNodeWindow(one.placed.node, host.openWindow ?? null);
      return true;
    }
    case "inspector":
      if (hit === undefined || (host.inspectorOpen && hit.id === host.picked?.id)) return false;
      event.preventDefault();
      // Routed through `onceSure` by the map so a letter that overtook a press waits its turn.
      host.inspectFound(hit);
      return true;
    case "parent":
      event.preventDefault();
      host.endSearch();
      return true;
    case "move":
      if (target.dataset.stoneButton !== host.frameFocus) return false;
      event.preventDefault();
      host.focusFound();
      return true;
    case "deselect":
      event.preventDefault();
      if (host.inspectorOpen) host.setInspector(false);
      else host.endSearch();
      return true;
    default:
      return false;
  }
}
