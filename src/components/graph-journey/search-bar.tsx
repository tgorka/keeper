/**
 * The search bar in the sky (epic-journey-search, E05-REQ-15; EXPERIENCE.md › States of the bar): a
 * pill at the top of the map that grows in place when it is pressed. No card and no dialog: a veil
 * darkens the sky behind the words and melts into it (`river-search.css`).
 *
 * It owns nothing but how it looks: what is asked and answered is `use-search.ts`, and the answer
 * stands on the search stone (`search-stone.tsx`). Every word a drive supplies is React text
 * (INV-12); only `transform` and `opacity` move, and nothing does with Motion off (INV-16).
 */
import { Search as SearchIcon, X } from "lucide-react";
import {
  type FocusEvent,
  Fragment,
  forwardRef,
  type KeyboardEvent,
  lazy,
  type RefObject,
  Suspense,
  useCallback,
  useEffect,
  useId,
  useImperativeHandle,
  useLayoutEffect,
  useRef,
  useState,
} from "react";
import type { DomainVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { cn } from "@/lib/utils";
import { driveKey } from "./atlas";
import type { CypherPanelProps } from "./cypher/contract";
import { DriveMark } from "./drive-marks";
import { withProperty, withTag } from "./find-rules";
import { AddChip, BANDS, Chip, KINDS } from "./finder";
import { PRIORITY_LABEL, useSearchChordLabel } from "./layout";
import type { SearchQuestion } from "./search-question";
import { MAX_ASKED, type SearchAnswer, type SearchState, type useCypherHelp } from "./use-search";

/** Where a query is written, whichever panel holds it. */
const QUERY_FIELD = ".journey-cypher :is(textarea, [contenteditable='true'])";

/** How long the bar takes to unfold, and the stones to sink. */
const UNFOLD_MS = 200;

const HOW: { id: SearchQuestion["how"]; label: string }[] = [
  { id: "best", label: "Best match" },
  { id: "words", label: "Exact words" },
  { id: "meaning", label: "Meaning" },
  { id: "cypher", label: "Cypher" },
];

/** A sentence that asks the graph; `blank` is what the person puts their own word for. */
interface Template {
  parts: readonly (string | { blank: string })[];
  query: string;
}

/**
 * The four the bar offers before anything is typed. The panel has them all (`cypher/templates.ts`),
 * and reads a sentence and its blanks back from the query's text: these are its queries, word for
 * word, so one picked here opens there with its blanks to fill.
 */
export const ASK_THE_GRAPH: readonly Template[] = [
  {
    parts: ["Files linked from ", { blank: "a note" }],
    query: `MATCH (file:Resource)<-[:links_to]-(other:Resource)
WHERE other.name = 'a note'
RETURN DISTINCT file
ORDER BY file.name`,
  },
  {
    parts: ["Folders holding the most files"],
    query: `MATCH (folder:Collection)-[:contains]->(file:Resource)
RETURN folder, count(file) AS files
ORDER BY files DESC
LIMIT 25`,
  },
  {
    parts: ["Everything tagged ", { blank: "#tag" }, " and what it links to"],
    query: `MATCH (thing)-[:HAS_TAG]->(:Tag {text: '#tag'})
OPTIONAL MATCH (thing)-[:links_to]->(other)
RETURN thing, collect(other) AS links
ORDER BY thing.name`,
  },
  {
    parts: ["How ", { blank: "this" }, " and ", { blank: "that" }, " are connected"],
    query: `MATCH (one {name: 'this'}), (two {name: 'that'}),
  path = shortestPath((one)-[*..8]-(two))
RETURN path`,
  },
];

const inWords = (template: Template) =>
  template.parts.map((part) => (typeof part === "string" ? part : part.blank)).join("");

const plural = (count: number, one: string, many: string) =>
  `${count.toLocaleString("en")} ${count === 1 ? one : many}`;

/** Where something was found: the drive when it is one, else how many. */
export function whereFound(drives: readonly string[]): string {
  return drives.length === 1 ? `in ${drives[0]}` : `in ${drives.length} drives`;
}

/** What an answer with nothing in it says. */
export function nothingFound({ question: { how } }: SearchAnswer): string {
  if (how === "cypher") return "The query ran and matched nothing.";
  return how === "words" ? "No file has these words." : "Nothing says or means this.";
}

/** The answer in one sentence, for a person who does not see the stone. */
export function announced(answer: SearchAnswer | null): string {
  if (answer === null) return "";
  if (answer.status === "failed") return answer.error ?? "";
  if (answer.problem !== null) return answer.problem.message;
  if (answer.count === 0) return nothingFound(answer);
  if (answer.question.how === "cypher") return plural(answer.count, "row", "rows");
  return `${answer.count.toLocaleString("en")} found ${whereFound(answer.drives)}`;
}

/** One filter that is on: what it is called, and the question without it. */
export interface NamedFilter {
  key: string;
  label: string;
  without: SearchQuestion;
}

/** Every filter on `question`, each with its name (E05-REQ-02). */
export function namedFilters(question: SearchQuestion, drives: readonly DomainVm[]): NamedFilter[] {
  const { under, kind, priorities, tags, properties } = question;
  const asked = drivesAsked(question, drives);
  const named = asked.length === drives.length ? [] : asked;
  return [
    ...(named.length === 0
      ? []
      : [
          {
            key: "drives",
            label: `Only in ${named.map((drive) => drive.domain).join(" and ")}`,
            without: { ...question, drives: null },
          },
        ]),
    ...(under === null
      ? []
      : [
          {
            key: "under",
            label: `Only under ${under.title}`,
            without: { ...question, under: null },
          },
        ]),
    ...(kind === null
      ? []
      : [
          {
            key: kind,
            label: KINDS.find(({ id }) => id === kind)?.label ?? kind,
            without: { ...question, kind: null },
          },
        ]),
    ...priorities.map((band) => ({
      key: band,
      label: PRIORITY_LABEL[band],
      without: { ...question, priorities: priorities.filter((one) => one !== band) },
    })),
    ...tags.map((tag) => ({
      key: `#${tag}`,
      label: `#${tag}`,
      without: { ...question, tags: tags.filter((one) => one !== tag) },
    })),
    ...properties.map((pair) => ({
      key: pair,
      label: pair,
      without: { ...question, properties: properties.filter((one) => one !== pair) },
    })),
  ];
}

/** Of the drives on the map, those `question` asks: all of them when it names none that is there. */
function drivesAsked(
  { drives: named }: SearchQuestion,
  drives: readonly DomainVm[],
): readonly DomainVm[] {
  const asked = named === null ? [] : drives.filter((drive) => named.includes(driveKey(drive)));
  return asked.length === 0 ? drives : asked;
}

const logPanel = logFailure("journey.cypherPanel");

/** The query's text and nothing else: until the panel is here, and when it cannot be. */
function PlainQuery({ query, onChange, onRun, onLeave }: CypherPanelProps) {
  return (
    <div className="journey-cypher">
      <textarea
        className="journey-cypher-field"
        aria-label="Cypher query"
        rows={3}
        spellCheck={false}
        value={query}
        onChange={(event) => onChange(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === "Escape") {
            event.preventDefault();
            event.stopPropagation();
            onLeave("bar");
          } else if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) {
            event.preventDefault();
            onRun(query, null);
          }
        }}
      />
    </div>
  );
}

const loadPanel = () => import("./cypher/cypher-panel");
const CypherPanel = lazy(() =>
  loadPanel().catch((error: unknown) => {
    // The person keeps their query, and it still runs.
    logPanel(error);
    return { default: PlainQuery };
  }),
);

/** Tells once that what it stands beside is mounted, through a `Suspense`. */
function Mounted({ then }: { then(): void }) {
  const told = useRef(then);
  useEffect(() => told.current(), []);
  return null;
}

/**
 * What changed its place or size with `state` slides there from where it was: the pill's ground
 * scales, what is in it moves with its edge. Measured, so it holds in every window's width.
 */
function useGrowth(bar: RefObject<HTMLElement | null>, state: string, motion: boolean) {
  const last = useRef<{ state: string; boxes: ReadonlyMap<string, DOMRect> } | null>(null);
  useLayoutEffect(() => {
    const parts = [...(bar.current?.querySelectorAll<HTMLElement>("[data-grow]") ?? [])];
    const boxes = new Map(
      parts.map((part) => [part.dataset.grow ?? "", part.getBoundingClientRect()]),
    );
    const before = last.current;
    last.current = { state, boxes };
    if (!motion || before === null || before.state === state) return;
    for (const part of parts) {
      const kind = part.dataset.grow ?? "";
      const [from, to] = [before.boxes.get(kind), boxes.get(kind)];
      if (from === undefined || to === undefined || from.width === 0 || to.width === 0) continue;
      if (typeof part.animate !== "function") continue;
      const x = kind === "end" ? from.right - to.right : from.left - to.left;
      const y = from.top - to.top;
      const scale =
        kind === "ground" ? ` scale(${from.width / to.width}, ${from.height / to.height})` : "";
      part.animate([{ transform: `translate(${x}px, ${y}px)${scale}` }, { transform: "none" }], {
        duration: UNFOLD_MS,
        easing: "ease-in-out",
      });
    }
  });
}

/**
 * The veil's size: the bar's own, so the dark always reaches past the words. Kept when the bar
 * folds, so what melts away is the veil that was there.
 */
function useVeil(bar: RefObject<HTMLElement | null>, unfolded: boolean) {
  const [size, setSize] = useState({ width: 0, height: 0 });
  useLayoutEffect(() => {
    const el = bar.current;
    if (el === null || !unfolded) return;
    const measure = () => {
      const { offsetWidth: width, offsetHeight: height } = el;
      setSize((held) =>
        held.width === width && held.height === height ? held : { width, height },
      );
    };
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, [bar, unfolded]);
  return size;
}

export interface SearchBarHandle {
  /** Unfold and put the cursor in the field, its text selected. */
  open(): void;
  focus(): void;
}

export interface SearchBarProps {
  search: SearchState;
  /** The drives on the map: what the bar searches. */
  drives: readonly DomainVm[];
  /** The stone the person is on, unless it is the root, which holds everything. */
  current: { id: string; title: string } | null;
  /** What is searched, in words: the field's name. */
  within: string;
  motion: boolean;
  help: ReturnType<typeof useCypherHelp>;
  /** Escape, or Down past the field: where focus goes next is the map's to say. */
  onLeave(to: "answer" | "bar"): void;
}

export const SearchBar = forwardRef<SearchBarHandle, SearchBarProps>(function SearchBar(
  { search, drives, current, within, motion, help, onLeave },
  ref,
) {
  const { question, answer, unfolded, waiting } = search;
  const bar = useRef<HTMLElement>(null);
  const field = useRef<HTMLInputElement>(null);
  const tabs = useId();
  const sheet = useId();
  const chord = useSearchChordLabel();
  const cypher = question.how === "cypher";
  const empty = question.text.trim() === "";
  const standing = answer !== null || waiting;
  const state = unfolded ? "open" : standing ? "answer" : "folded";
  const [notice, setNotice] = useState<string | null>(null);
  useGrowth(bar, `${state} ${cypher}`, motion);
  const veil = useVeil(bar, unfolded);

  // ── Focus ──
  /** The field there is: the words', or the query's. */
  const fieldNow = useCallback(
    () => field.current ?? bar.current?.querySelector<HTMLElement>(QUERY_FIELD) ?? null,
    [],
  );
  const focusField = useCallback(
    (select = false) => {
      const target = fieldNow();
      if (target === null) return;
      target.focus();
      if (target instanceof HTMLInputElement) {
        if (select) target.select();
      } else if (target instanceof HTMLTextAreaElement) {
        const end = target.value.length;
        target.setSelectionRange(select ? 0 : end, end);
      }
    },
    [fieldNow],
  );
  // What a press unmounts (a tab's field, a recent search) hands focus to the field that is there
  // next: the words', or the query's.
  const wanted = useRef<{ query: boolean; select?: boolean } | null>(null);
  useEffect(() => {
    if (wanted.current === null || wanted.current.query !== cypher || fieldNow() === null) return;
    const { select } = wanted.current;
    wanted.current = null;
    focusField(select);
  });
  // What else goes with the cursor in it — a chip that took itself off, the field of words read as a
  // query while they are typed — leaves it to the field too.
  const held = useRef<Element | null>(null);
  useEffect(() => {
    if (held.current === null || held.current.isConnected) return;
    held.current = null;
    if (unfolded && document.activeElement === document.body) focusField();
  });
  useImperativeHandle(
    ref,
    () => ({
      open: () => {
        wanted.current = { query: cypher, select: true };
        search.unfold();
        // Already unfolded, nothing is drawn again.
        if (unfolded) {
          wanted.current = null;
          focusField(true);
        }
      },
      focus: () => {
        // Folded over a query, the pill is a button that opens it.
        if (fieldNow() !== null) focusField();
        else bar.current?.querySelector<HTMLElement>(".journey-search-query")?.focus();
      },
    }),
    [search.unfold, unfolded, cypher, focusField, fieldNow],
  );
  useEffect(() => {
    if (unfolded) void loadPanel().catch(logPanel);
    else setNotice(null);
  }, [unfolded]);

  const onBlur = (event: FocusEvent<HTMLElement>) => {
    const root = event.currentTarget;
    if (root.contains(event.relatedTarget)) return;
    if (event.relatedTarget !== null) {
      search.fold();
      return;
    }
    if (!unfolded) return;
    // Nothing took focus: the window lost it, a control of the bar's own left, or the person
    // pressed what takes none. Only the last folds the bar, and focus goes where Escape sends it.
    requestAnimationFrame(() => {
      const nowhere = document.activeElement === document.body;
      if (document.hasFocus() && root.isConnected && nowhere) onLeave("bar");
    });
  };

  const run = () => {
    if (!empty) search.run();
  };
  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.nativeEvent.isComposing) return;
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      onLeave("bar");
    } else if (event.key === "Enter") {
      event.preventDefault();
      search.unfold();
      run();
    } else if (event.key === "ArrowDown") {
      event.preventDefault();
      if (answer !== null) onLeave("answer");
      else search.unfold();
    }
  };
  // Escape anywhere else in the bar is the field's.
  const onBarKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    if (event.key !== "Escape" || event.defaultPrevented) return;
    event.preventDefault();
    event.stopPropagation();
    onLeave("bar");
  };

  // A query that answered gives its place to the answer: the panel would stand over it. One with a
  // mistake stays, with the cursor in it. `before` is what stood when it was run: not its answer.
  const ran = useRef<{ before: SearchAnswer | null } | null>(null);
  useEffect(() => {
    if (ran.current === null || waiting || answer === null || answer === ran.current.before) return;
    ran.current = null;
    if (answer.question.how === "cypher" && answer.problem === null) onLeave("answer");
  }, [waiting, answer, onLeave]);

  const pick = (next: SearchQuestion) => {
    const query = next.how === "cypher";
    wanted.current = { query };
    ran.current = query ? { before: answer } : null;
    search.ask(next);
  };

  const how = (id: SearchQuestion["how"], from: "press" | "arrow") => {
    if (from === "press") wanted.current = { query: id === "cypher" };
    search.setHow(id);
  };

  const panel: CypherPanelProps = {
    query: question.text,
    onChange: (text) => search.change({ text }),
    onRun: (text, sentence) => {
      const same = text === question.text;
      ran.current = { before: answer };
      search.run({ text, sentence: sentence ?? (same ? question.sentence : null) });
    },
    running: waiting,
    problem:
      answer?.question.how === "cypher" && answer.question.text === question.text.trim()
        ? answer.problem
        : null,
    vocabulary: help.vocabulary,
    check: help.check,
    titles: help.titles,
    onLeave,
  };

  const clear = (
    <button
      type="button"
      className="journey-search-clear"
      aria-label="Clear search"
      onClick={() => {
        search.end();
        if (unfolded) wanted.current = { query: false };
      }}
    >
      <X className="size-4" aria-hidden />
    </button>
  );

  return (
    <search
      ref={bar}
      className="journey-search"
      aria-label={within}
      data-state={state}
      data-how={cypher ? "cypher" : "words"}
      data-over={answer === null ? undefined : ""}
      onFocus={(event) => {
        held.current = event.target;
      }}
      onBlur={onBlur}
      onKeyDown={onBarKeyDown}
    >
      <div
        className="journey-search-veil"
        aria-hidden
        style={
          veil.width === 0
            ? undefined
            : ({ "--bar-w": `${veil.width}px`, "--bar-h": `${veil.height}px` } as object)
        }
      />
      {cypher && unfolded ? (
        <>
          <SearchIcon className="journey-search-icon" aria-hidden />
          <Suspense fallback={<PlainQuery {...panel} />}>
            <CypherPanel {...panel} />
            <Mounted
              then={() => {
                // The panel took the plain field's place with the cursor in it.
                const held = document.activeElement;
                if (held === document.body || held === null) focusField();
              }}
            />
          </Suspense>
          {!empty && clear}
        </>
      ) : (
        // biome-ignore lint/a11y/noStaticElementInteractions: the pill widens the field it holds; keys go to the field itself.
        // biome-ignore lint/a11y/useKeyWithClickEvents: as above.
        <div
          className="journey-search-field"
          onClick={(event) => {
            if (event.target instanceof Element && event.target.closest("button") !== null) return;
            search.unfold();
            field.current?.focus();
          }}
        >
          <span className="journey-search-ground" data-grow="ground" aria-hidden />
          <span className="journey-search-lead" data-grow="lead">
            <SearchIcon className="journey-search-icon" aria-hidden />
            {cypher ? (
              <button
                type="button"
                className="journey-search-query"
                aria-label={`Change the query: ${question.text}`}
                onClick={() => {
                  wanted.current = { query: true };
                  search.unfold();
                }}
              >
                {question.text.replace(/\s+/g, " ")}
              </button>
            ) : (
              <input
                ref={field}
                type="search"
                className="journey-search-input"
                aria-label={`Search ${within}`}
                aria-busy={waiting}
                placeholder={`Search ${within}`}
                maxLength={MAX_ASKED}
                spellCheck={false}
                autoComplete="off"
                value={question.text}
                onChange={(event) => {
                  search.unfold();
                  search.change({ text: event.target.value });
                }}
                onKeyDown={onKeyDown}
              />
            )}
          </span>
          <span className="journey-search-end" data-grow="end">
            {waiting && <span className="journey-search-waiting">Searching…</span>}
            {empty ? <kbd className="journey-kbd">{chord}</kbd> : clear}
          </span>
        </div>
      )}
      {unfolded && (
        <div className="journey-search-how">
          <Tabs id={tabs} controls={sheet} how={question.how} onPick={how} />
          {search.switched && (
            <button
              type="button"
              className="journey-search-offer"
              onClick={() => {
                wanted.current = { query: false };
                search.asWords();
              }}
            >
              Search for these words instead
            </button>
          )}
        </div>
      )}
      {unfolded && !cypher && (
        <div
          id={sheet}
          role="tabpanel"
          aria-labelledby={`${tabs}-${question.how}`}
          className="journey-search-sheet"
        >
          <Where
            question={question}
            drives={drives}
            current={current}
            notice={notice}
            onNotice={setNotice}
            onChange={search.change}
          />
          {empty && (
            <Before
              recent={search.recent}
              onPick={pick}
              onTemplate={(template) => {
                wanted.current = { query: true };
                search.setHow("cypher");
                search.change({ text: template.query, sentence: inWords(template) });
              }}
            />
          )}
        </div>
      )}
      <p className="sr-only" role="status" aria-live="polite">
        {waiting ? "" : announced(answer)}
      </p>
    </search>
  );
});

function Tabs({
  id,
  controls,
  how,
  onPick,
}: {
  id: string;
  controls: string;
  how: SearchQuestion["how"];
  onPick(how: SearchQuestion["how"], from: "press" | "arrow"): void;
}) {
  const list = useRef<HTMLDivElement>(null);
  return (
    <div
      ref={list}
      role="tablist"
      aria-label="How to search"
      className="journey-search-tabs"
      onKeyDown={(event) => {
        const at = HOW.findIndex((one) => one.id === how);
        const to =
          event.key === "ArrowRight"
            ? (at + 1) % HOW.length
            : event.key === "ArrowLeft"
              ? (at + HOW.length - 1) % HOW.length
              : event.key === "Home"
                ? 0
                : event.key === "End"
                  ? HOW.length - 1
                  : -1;
        if (to < 0 || event.ctrlKey || event.metaKey || event.altKey) return;
        event.preventDefault();
        event.stopPropagation();
        onPick(HOW[to].id, "arrow");
        list.current?.querySelectorAll<HTMLElement>('[role="tab"]')[to]?.focus();
      }}
    >
      {HOW.map((one) => (
        <button
          key={one.id}
          id={`${id}-${one.id}`}
          type="button"
          role="tab"
          aria-selected={one.id === how}
          aria-controls={one.id === how && how !== "cypher" ? controls : undefined}
          tabIndex={one.id === how ? 0 : -1}
          className="journey-search-tab"
          onClick={() => onPick(one.id, "press")}
        >
          {one.label}
        </button>
      ))}
    </div>
  );
}

/** Where to search: every drive, unless the person narrows it here (E05-REQ-02). */
function Where({
  question,
  drives,
  current,
  notice,
  onNotice,
  onChange,
}: {
  question: SearchQuestion;
  drives: readonly DomainVm[];
  current: { id: string; title: string } | null;
  notice: string | null;
  onNotice(notice: string | null): void;
  onChange(part: Partial<SearchQuestion>): void;
}) {
  const { under, kind, priorities, tags, properties } = question;
  const change = (part: Partial<SearchQuestion>) => {
    onNotice(null);
    onChange(part);
  };
  const asked = drivesAsked(question, drives);
  const toggle = (drive: DomainVm) => {
    const next = asked.includes(drive)
      ? asked.filter((one) => one !== drive)
      : drives.filter((one) => one === drive || asked.includes(one));
    change({ drives: next.length === drives.length ? null : next.map(driveKey) });
  };
  return (
    <>
      {/* biome-ignore lint/a11y/useSemanticElements: a group of filter toggles, not a form's fieldset. */}
      <div role="group" aria-label="Where to search" className="journey-search-where">
        {drives.length > 1 && (
          <>
            {drives.map((drive) => {
              const on = asked.includes(drive);
              const last = on && asked.length === 1;
              return (
                <Chip
                  key={driveKey(drive)}
                  pressed={on}
                  // Something is searched, whatever is pressed.
                  disabled={last}
                  title={
                    last
                      ? undefined
                      : on
                        ? `Leave ${drive.domain} out`
                        : `Search ${drive.domain} too`
                  }
                  onClick={() => toggle(drive)}
                >
                  <DriveMark drive={drive} />
                  {drive.domain}
                </Chip>
              );
            })}
            <span className="journey-search-rule" aria-hidden />
          </>
        )}
        {under !== null && under.id !== current?.id && (
          <Chip pressed onClick={() => change({ under: null })}>
            Only under {under.title}
          </Chip>
        )}
        {current !== null && (
          <Chip
            pressed={under?.id === current.id}
            onClick={() => change({ under: under?.id === current.id ? null : current })}
          >
            Only under {current.title}
          </Chip>
        )}
        {KINDS.map(({ id, label }) => (
          <Chip
            key={id}
            pressed={kind === id}
            onClick={() => change({ kind: kind === id ? null : id })}
          >
            {label}
          </Chip>
        ))}
        {BANDS.map((band) => (
          <Chip
            key={band}
            pressed={priorities.includes(band)}
            onClick={() =>
              change({
                priorities: priorities.includes(band)
                  ? priorities.filter((one) => one !== band)
                  : [...priorities, band],
              })
            }
          >
            {PRIORITY_LABEL[band]}
          </Chip>
        ))}
        {tags.map((tag) => (
          <Chip
            key={`#${tag}`}
            pressed
            onClick={() => change({ tags: tags.filter((one) => one !== tag) })}
          >
            #{tag}
            <span className="sr-only"> (remove)</span>
          </Chip>
        ))}
        {properties.map((pair) => (
          <Chip
            key={pair}
            pressed
            onClick={() => change({ properties: properties.filter((one) => one !== pair) })}
          >
            {pair}
            <span className="sr-only"> (remove)</span>
          </Chip>
        ))}
        <AddChip
          label="Only with a tag"
          placeholder="+ #tag"
          onAdd={(raw) => {
            const { list, notice } = withTag(tags, raw);
            if (list !== tags) change({ tags: list });
            onNotice(notice);
          }}
        />
        <AddChip
          label="Only with a property"
          placeholder="+ key=value"
          onAdd={(raw) => {
            const { list, notice } = withProperty(properties, raw);
            if (list !== properties) change({ properties: list });
            onNotice(notice);
          }}
        />
      </div>
      {notice !== null && (
        <p className="journey-search-notice" role="status">
          {notice}
        </p>
      )}
    </>
  );
}

/** Before a word is typed: what was asked lately, and four sentences that ask the graph. */
function Before({
  recent,
  onPick,
  onTemplate,
}: {
  recent: SearchState["recent"];
  onPick(question: SearchQuestion): void;
  onTemplate(template: Template): void;
}) {
  const [recentId, askId] = [useId(), useId()];
  return (
    <div className="journey-search-columns">
      <section aria-labelledby={recentId}>
        <h3 id={recentId}>Recent</h3>
        {recent.length === 0 ? (
          <p className="journey-search-quiet">What you find is kept here, on this device.</p>
        ) : (
          <ul>
            {recent.map(({ question, found }) => {
              const query = question.how === "cypher";
              return (
                <li key={JSON.stringify(question)}>
                  <button
                    type="button"
                    className="journey-search-item"
                    onClick={() => onPick(question)}
                  >
                    <span
                      className={cn(
                        "journey-search-said",
                        query && !question.sentence && "journey-search-code",
                      )}
                    >
                      {question.sentence ?? question.text.replace(/\s+/g, " ")}
                    </span>
                    <small>{query ? "Cypher" : `${found.toLocaleString("en")} found`}</small>
                  </button>
                </li>
              );
            })}
          </ul>
        )}
      </section>
      <section aria-labelledby={askId}>
        <h3 id={askId}>Ask the graph</h3>
        <ul>
          {ASK_THE_GRAPH.map((template) => (
            <li key={template.query}>
              <button
                type="button"
                className="journey-search-item"
                onClick={() => onTemplate(template)}
              >
                <span className="journey-search-said">
                  {template.parts.map((part, at) =>
                    typeof part === "string" ? (
                      // biome-ignore lint/suspicious/noArrayIndexKey: a sentence's parts never move.
                      <Fragment key={at}>{part}</Fragment>
                    ) : (
                      <em key={part.blank}>{part.blank}</em>
                    ),
                  )}
                </span>
              </button>
            </li>
          ))}
        </ul>
      </section>
    </div>
  );
}
