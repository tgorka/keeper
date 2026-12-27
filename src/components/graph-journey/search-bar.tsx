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
  type ClipboardEvent,
  type FocusEvent,
  Fragment,
  forwardRef,
  type KeyboardEvent,
  lazy,
  type MouseEvent,
  type RefObject,
  Suspense,
  useCallback,
  useEffect,
  useId,
  useImperativeHandle,
  useLayoutEffect,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import type { DomainVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import { cn } from "@/lib/utils";
import { type Atlas, domainOf, driveKey, type TagOption } from "./atlas";
import { CLAUSE, isCommandInput } from "./commands/detect";
import type { SavedInBar } from "./commands/saved";
import { useBarCommands } from "./commands/use-commands";
import type { CypherPanelProps } from "./cypher/contract";
import { DriveMark } from "./drive-marks";
import {
  type Added,
  addTagFilter,
  removeTagFilter,
  toggleTagFilter,
  withNamedProperty,
} from "./find-rules";
import { AddChip, BANDS, Chip, KINDS, TagChip } from "./finder";
import { PRIORITY_LABEL, useSearchChordLabel } from "./layout";
import { FACE_FILTER } from "./pressed";
import type { SearchQuestion } from "./search-question";
import type { JourneyCommandsShell } from "./shell-port";
import {
  ASK_PAUSE_MS,
  isQuery,
  MAX_ASKED,
  type Question,
  type SearchAnswer,
  type SearchState,
  useCypherHelp,
} from "./use-search";
import "./search-bar.css";
import { NOTHING_TO_KEEP } from "@/lib/typed-fields";

/** Where a query is written, whichever panel holds it. */
const QUERY_FIELD = ".journey-cypher :is(textarea, [contenteditable='true'])";

/** What takes the cursor by itself when it is pressed. */
const TYPED_IN = "input, textarea, select, [contenteditable]:not([contenteditable='false'])";
/** What can have focus. */
const CONTROL = `${TYPED_IN}, button, a[href], summary, [tabindex]`;

/** How long the bar takes to unfold, and the stones to sink. */
const UNFOLD_MS = 200;

const HOW: { id: SearchQuestion["how"]; label: string }[] = [
  { id: "best", label: "Best match" },
  { id: "words", label: "Exact words" },
  { id: "meaning", label: "Meaning" },
  { id: "cypher", label: "Cypher" },
];

const plural = (count: number, one: string, many: string) =>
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
  if (answer.question.how === "cypher") return plural(answer.count, "row", "rows") + far;
  return `${counted(answer)} found${far} ${whereFound(answer.drives)}`;
}

/** One filter that is on: what it is called, and the question without it. */
export interface NamedFilter {
  key: string;
  label: string;
  excluded?: boolean;
  without: SearchQuestion;
}

/** Every filter on `question`, each with its name (E05-REQ-02). */
export function namedFilters(question: SearchQuestion, drives: readonly DomainVm[]): NamedFilter[] {
  const { under, kind, priorities, tags, properties } = question;
  const excludedTags = question.excludedTags ?? [];
  const { drives: named } = question;
  // Those of the map, all of them, narrow nothing.
  const narrowing =
    named !== null &&
    (named.length !== drives.length || !drives.every((drive) => named.includes(driveKey(drive))));
  return [
    ...(!narrowing
      ? []
      : [
          {
            key: "drives",
            label: `Only in ${named.map(domainOf).join(" and ")}`,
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
    ...excludedTags.map((tag) => ({
      key: `-#${tag}`,
      label: `−#${tag}`,
      excluded: true,
      without: {
        ...question,
        excludedTags: excludedTags.filter((one) => one !== tag),
      },
    })),
    ...properties.map((pair) => ({
      key: pair,
      label: pair,
      without: { ...question, properties: properties.filter((one) => one !== pair) },
    })),
  ];
}

/** What narrows `question`, in words that go on from “Search”; `null` when nothing does. */
function limits(question: SearchQuestion, drives: readonly DomainVm[]): string | null {
  const named = namedFilters(question, drives).map(({ label }) => label);
  return named.length === 0 ? null : named.join(", ").replace(/^Only/, "only");
}

/** Whether two questions are asked of the same place. */
const samePlace = (a: SearchQuestion, b: SearchQuestion): boolean =>
  JSON.stringify([a.drives, a.under?.id]) === JSON.stringify([b.drives, b.under?.id]);

/** The drives to choose from: those on the map, and those `question` names though they are not. */
function drivesOffered(
  { drives: named }: SearchQuestion,
  drives: readonly DomainVm[],
): readonly DomainVm[] {
  const on = new Set(drives.map(driveKey));
  const off = (named ?? []).filter((key) => !on.has(key));
  return [
    ...drives,
    ...off.map((key) => {
      const domain = domainOf(key);
      return { domain, server: key.slice(0, -domain.length - 1) };
    }),
  ];
}

const logPanel = logFailure("journey.cypherPanel");
const logTagInput = logFailure("journey.tagInput");

/** The query's text and nothing else: until the panel is here, and when it cannot be. */
function PlainQuery({ query, onChange, onRun, onLeave }: CypherPanelProps) {
  return (
    <div className="journey-cypher">
      <textarea
        {...NOTHING_TO_KEEP}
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

const NO_HIDDEN: readonly string[] = [];

/**
 * What changed its place or size with `state` slides there from where it was: the pill's ground
 * scales, what is in it moves with its edge. Measured, so it holds in every window's width.
 */
function useGrowth(bar: RefObject<HTMLElement | null>, state: string, motion: boolean) {
  const last = useRef<{ state: string; boxes: ReadonlyMap<string, DOMRect> } | null>(null);
  useEffect(() => {
    if (!motion || typeof window === "undefined") return;
    const clear = () => {
      last.current = null;
    };
    window.addEventListener("resize", clear);
    return () => window.removeEventListener("resize", clear);
  }, [motion]);
  useLayoutEffect(() => {
    if (!motion) {
      last.current = null;
      return;
    }
    const parts = [...(bar.current?.querySelectorAll<HTMLElement>("[data-grow]") ?? [])];
    const boxes = new Map(
      parts.map((part) => [part.dataset.grow ?? "", part.getBoundingClientRect()]),
    );
    const before = last.current;
    last.current = { state, boxes };
    if (before === null || before.state === state) return;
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
  }, [bar, state, motion]);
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
  /** Supplied directly in standalone harnesses; otherwise read here so `RiverView` does not re-render when help loads. */
  help?: ReturnType<typeof useCypherHelp>;
  atlas?: Atlas | null;
  hidden?: readonly string[];
  /** Command handlers from the shell (epic-commands, CV/AD-6). */
  commands?: JourneyCommandsShell;
  /** What the person saved, for the commands of it (MW/AD-4). */
  saved?: SavedInBar;
  /** Navigate to a feature place after a bar command opens its prepared form. */
  onOpenPlace?(id: string): void;
  /** Called synchronously when the person begins typing in the bar, without re-rendering the map. */
  onTyping?(): void;
  /** Escape, or Down past the field: where focus goes next is the map's to say. */
  onLeave(to: "answer" | "bar"): void;
}

export const SearchBar = forwardRef<SearchBarHandle, SearchBarProps>(function SearchBar(
  {
    search,
    drives,
    current,
    within,
    motion,
    help: givenHelp,
    atlas,
    hidden,
    commands: commandShell,
    saved,
    onOpenPlace,
    onTyping,
    onLeave,
  },
  ref,
) {
  const { question, answer, unfolded, waiting } = search;
  const bar = useRef<HTMLElement>(null);
  const field = useRef<HTMLInputElement>(null);
  const tabs = useId();
  const sheet = useId();
  const chord = useSearchChordLabel();
  const cypher = question.how === "cypher";

  // Keep the live words field local to `SearchBar` so each keystroke paints synchronously without
  // re-rendering `RiverView`, and push the text upward only after `ASK_PAUSE_MS` or on explicit
  // actions (Enter, Escape, blur, tab/chip changes, Cypher clause, clear).
  const [synced, setSynced] = useState(() => ({
    revision: search.revision,
    text: question.text,
  }));
  const [draftState, setDraftState] = useState(() => ({ text: question.text, dirty: false }));
  const extChanged = search.revision !== undefined && search.revision !== synced.revision;
  const propChanged = search.revision === undefined && question.text !== synced.text;
  if (extChanged || propChanged) {
    setSynced({ revision: search.revision, text: question.text });
    setDraftState({ text: question.text, dirty: false });
  }
  const draft = draftState.text;
  const draftRef = useRef(draft);
  const dirtyRef = useRef(draftState.dirty);
  const editBaseRevRef = useRef(search.syncRevision?.() ?? search.revision ?? 0);
  const composingRef = useRef(false);
  const preComposeRef = useRef(draft);
  const endCommandsComposition = useRef<() => void>(() => {});
  const draftTimer = useRef<ReturnType<typeof setTimeout> | null>(null);

  const cancelDraftTimer = useCallback(() => {
    if (draftTimer.current !== null) clearTimeout(draftTimer.current);
    draftTimer.current = null;
  }, []);
  useEffect(() => cancelDraftTimer, [cancelDraftTimer]);

  const resetComposition = useCallback(() => {
    if (!composingRef.current) return;
    composingRef.current = false;
    endCommandsComposition.current();
  }, []);

  // Commit synced external resets to refs and clear any pending debounce timer outside render.
  useLayoutEffect(() => {
    cancelDraftTimer();
    resetComposition();
    draftRef.current = synced.text;
    dirtyRef.current = false;
    editBaseRevRef.current = synced.revision ?? 0;
  }, [cancelDraftTimer, resetComposition, synced.revision, synced.text]);

  const setLocalDraft = useCallback(
    (text: string, dirty: boolean) => {
      draftRef.current = text;
      dirtyRef.current = dirty;
      if (dirty) editBaseRevRef.current = search.syncRevision?.() ?? search.revision ?? 0;
      setDraftState({ text, dirty });
    },
    [search.revision, search.syncRevision],
  );

  const visibleText = cypher ? question.text : draft;
  const literal = question.literal === true && !draftState.dirty;
  const empty = visibleText.trim() === "";
  const ownHelp = useCypherHelp(
    givenHelp === undefined ? (atlas ?? null) : null,
    hidden ?? NO_HIDDEN,
    givenHelp === undefined && unfolded && (cypher || empty),
    question,
  );
  const help = givenHelp ?? ownHelp;
  const standing = answer !== null || waiting;
  /** What the words are searched for in, when that is not everything; the stone says it of an answer. */
  const limited = cypher || !empty ? null : limits(question, drives);
  /** Where the panel's help stands. */
  const [below, setBelow] = useState<HTMLElement | null>(null);
  const state = unfolded ? "open" : standing ? "answer" : "folded";
  const [notice, setNotice] = useState<string | null>(null);
  useGrowth(bar, `${state} ${cypher}`, motion);
  const veil = useVeil(bar, unfolded);

  /** Push any uncommitted words upward so Escape, blur, tabs and chips never lose them. */
  const flushDraft = useCallback(
    (now: boolean) => {
      cancelDraftTimer();
      if (cypher || !dirtyRef.current) return;
      if (search.syncRevision !== undefined && search.syncRevision() !== editBaseRevRef.current) {
        dirtyRef.current = false;
        return;
      }
      const text = draftRef.current;
      const live = search.liveText?.() ?? question.text;
      dirtyRef.current = false;
      if (text !== live) {
        search.change({ text }, now ? { now: true } : false);
      }
    },
    [cancelDraftTimer, cypher, question.text, search.change, search.liveText, search.syncRevision],
  );

  const scheduleDraft = (nextText: string, prevText: string) => {
    cancelDraftTimer();
    const commands = shellRegistryStore.getState().registry?.commands ?? [];
    if (!cypher && isCommandInput(nextText, commands)) return;
    if (!cypher && help.queries && CLAUSE.test(nextText) && !CLAUSE.test(prevText)) {
      dirtyRef.current = false;
      search.change({ text: nextText });
      return;
    }
    const live = search.liveText?.() ?? question.text;
    if (nextText.trim() === "") {
      if (live !== nextText) {
        dirtyRef.current = false;
        search.change({ text: nextText }, { now: true });
      }
      return;
    }
    draftTimer.current = setTimeout(() => {
      draftTimer.current = null;
      if (!dirtyRef.current) return;
      if (search.syncRevision !== undefined && search.syncRevision() !== editBaseRevRef.current) {
        dirtyRef.current = false;
        return;
      }
      const currentText = draftRef.current;
      const currentLive = search.liveText?.() ?? question.text;
      dirtyRef.current = false;
      if (currentText !== currentLive) {
        search.change({ text: currentText }, { now: true, deferred: true });
      }
    }, ASK_PAUSE_MS);
  };

  // A query that was run, or a search asked again, gives its place to the answer: the panel would
  // stand over it. One with a mistake stays, with the cursor in it. `before` is what stood when it
  // was asked: not its answer. `folded` is a bar that was folded for it.
  const ran = useRef<{
    before: SearchAnswer | null;
    text: string;
    how: SearchQuestion["how"];
    folded: boolean;
  } | null>(null);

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
  /** The field, or the button a query is in while the bar is folded. */
  const focusPill = useCallback(() => {
    if (fieldNow() !== null) focusField();
    else bar.current?.querySelector<HTMLElement>(".journey-search-query")?.focus();
  }, [fieldNow, focusField]);
  // What a press unmounts (a tab's field, a recent search) hands focus to the field that is there
  // next: the words', or the query's. `folded` waits for the bar to be.
  const wanted = useRef<{ query: boolean; select?: boolean; folded?: boolean } | null>(null);
  useEffect(() => {
    const { current } = wanted;
    if (current === null || current.query !== cypher) return;
    if (current.folded === true ? unfolded : fieldNow() === null) return;
    wanted.current = null;
    if (current.folded === true) focusPill();
    else focusField(current.select);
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
      focus: focusPill,
    }),
    [search.unfold, unfolded, cypher, focusField, focusPill],
  );
  const faceFilter = useSyncExternalStore(FACE_FILTER.subscribe, FACE_FILTER.get);
  useEffect(() => {
    if (unfolded) {
      void loadPanel().catch(logPanel);
      void FACE_FILTER.load().catch(logTagInput);
    } else setNotice(null);
  }, [unfolded]);

  // What the pointer is down on, wherever it is: on a Mac a pressed button takes no focus, so a
  // blur alone does not say where the person went.
  const pressed = useRef<Element | null>(null);
  useEffect(() => {
    if (!unfolded) return;
    const down = ({ target }: Event) => {
      pressed.current = target instanceof Element ? target : null;
    };
    const up = () => {
      pressed.current = null;
    };
    const events = { pointerdown: down, mousedown: down, pointercancel: up, mouseup: up };
    for (const [name, then] of Object.entries(events)) document.addEventListener(name, then, true);
    return () => {
      up();
      for (const [name, then] of Object.entries(events)) {
        document.removeEventListener(name, then, true);
      }
    };
  }, [unfolded]);

  const inPopover = (node: Node | null): boolean =>
    node instanceof Element && node.closest('[data-tag-popover][data-surface="search"]') !== null;

  const onBlur = (event: FocusEvent<HTMLElement>) => {
    const root = event.currentTarget;
    if (root.contains(event.relatedTarget) || inPopover(event.relatedTarget)) return;
    if (event.relatedTarget !== null) {
      // The person has gone on: an answer still on its way does not call them back.
      ran.current = null;
      resetComposition();
      flushDraft(false);
      search.fold();
      return;
    }
    if (!unfolded) return;
    const inside = root.contains(pressed.current) || inPopover(pressed.current);
    const control = pressed.current?.closest<HTMLElement>(CONTROL) ?? null;
    // Nothing took focus: the window lost it, a control of the bar's own left, or the person
    // pressed what takes none. Pressed in the bar, the cursor stays in the field. Pressed on a
    // control elsewhere, that has it, as it would on any other machine, or what it opened has. Else
    // it goes where Escape sends it.
    requestAnimationFrame(() => {
      if (!document.hasFocus() || !root.isConnected) return;
      const active = document.activeElement;
      const nowhere = active === null || active === document.body;
      if (nowhere && inside) {
        focusField();
        return;
      }
      if (nowhere && control === null) {
        resetComposition();
        flushDraft(false);
        onLeave("bar");
        return;
      }
      if (!nowhere && (root.contains(active) || inPopover(active))) return;
      ran.current = null;
      if (nowhere) control?.focus({ preventScroll: true });
      resetComposition();
      flushDraft(false);
      search.fold();
    });
  };
  // A press in the bar leaves the cursor in the field: on a chip, a tab, a recent search, and on the
  // words between them.
  const onMouseDown = (event: MouseEvent<HTMLElement>) => {
    if (event.target instanceof Element && event.target.closest(TYPED_IN) !== null) return;
    event.preventDefault();
  };

  const barCommands = useBarCommands({
    text: visibleText,
    cypher: cypher || literal,
    unfolded,
    shell: commandShell,
    queries: help.queries,
    saved,
    getInput: () => field.current,
    onText: (nextText) => {
      const prevText = draftRef.current;
      setLocalDraft(nextText, true);
      if (nextText.trim() !== "") onTyping?.();
      if (!unfolded) search.unfold();
      scheduleDraft(nextText, prevText);
    },
    onCancelSearch: () => {
      cancelDraftTimer();
      dirtyRef.current = false;
      search.stop();
    },
    onOpenCypher: () => {
      cancelDraftTimer();
      resetComposition();
      setLocalDraft("", false);
      wanted.current = { query: true };
      search.change({ text: "" });
      search.setHow("cypher");
      search.unfold();
    },
    onOpenPlace,
    onDone: () => {
      cancelDraftTimer();
      resetComposition();
      setLocalDraft("", false);
      search.end();
      search.fold();
    },
  });

  endCommandsComposition.current = barCommands.onCompositionEnd;
  // Switching to Cypher unmounts the `<input>` without firing `compositionend`.
  useEffect(() => {
    if (cypher) resetComposition();
  }, [cypher, resetComposition]);

  const run = () => {
    cancelDraftTimer();
    const text = cypher ? question.text : draftRef.current;
    if (text.trim() !== "") {
      dirtyRef.current = false;
      search.run(cypher ? {} : { text });
    }
  };
  const onKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (
      composingRef.current ||
      event.nativeEvent.isComposing ||
      event.key === "Process" ||
      event.keyCode === 229
    )
      return;
    if (barCommands.onKeyDown(event)) return;
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      flushDraft(false);
      onLeave("bar");
    } else if (event.key === "Enter") {
      event.preventDefault();
      if (!unfolded) search.unfold();
      run();
    } else if (event.key === "ArrowDown") {
      event.preventDefault();
      if (answer !== null) {
        flushDraft(false);
        onLeave("answer");
      } else if (!unfolded) search.unfold();
    }
  };
  // Escape anywhere else in the bar is the field's.
  const onBarKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    if (event.key !== "Escape" || event.defaultPrevented) return;
    event.preventDefault();
    event.stopPropagation();
    flushDraft(false);
    onLeave("bar");
  };

  useEffect(() => {
    const { current } = ran;
    if (current === null || waiting || answer === null || answer === current.before) return;
    ran.current = null;
    // Whoever has written since, asks in another way, or opened the bar again, is not done here.
    const sameText = (cypher ? question.text : draftRef.current) === current.text;
    const same = sameText && question.how === current.how;
    if (answer.problem === null && same && !(current.folded && unfolded)) onLeave("answer");
  }, [waiting, answer, cypher, question.text, question.how, unfolded, onLeave]);

  // One asked before is asked as anything else outside the bar asks it: the bar folds, and the
  // answer has the cursor when it lands.
  const pick = (next: SearchQuestion) => {
    cancelDraftTimer();
    resetComposition();
    setLocalDraft(next.text, false);
    wanted.current = { query: next.how === "cypher", folded: true };
    ran.current = { before: answer, text: next.text, how: next.how, folded: true };
    search.ask(next);
  };

  const how = (id: SearchQuestion["how"], from: "press" | "arrow") => {
    resetComposition();
    flushDraft(false);
    if (from === "press") wanted.current = { query: id === "cypher" };
    search.setHow(id);
  };

  // A paste is one press, and may be a query whole: its lines, and all of it, which the words' field
  // would not take.
  const onPaste = (event: ClipboardEvent<HTMLInputElement>) => {
    const { value, selectionStart, selectionEnd } = event.currentTarget;
    const [from, to] = [selectionStart ?? value.length, selectionEnd ?? value.length];
    const pasted = event.clipboardData.getData("text/plain").replace(/\r\n?/g, "\n");
    const whole = value.slice(0, from) + pasted + value.slice(to);
    setNotice(null);
    if (help.queries && isQuery(whole)) {
      event.preventDefault();
      cancelDraftTimer();
      resetComposition();
      setLocalDraft(whole, false);
      wanted.current = { query: true };
      search.unfold();
      search.paste(whole);
    } else if (whole.length > MAX_ASKED) {
      setNotice(`The first ${MAX_ASKED} letters are searched for: no search takes more.`);
    }
  };

  const mistaken = answer?.question.how === "cypher" ? answer : null;
  const panel: CypherPanelProps = {
    query: question.text,
    onChange: (text, whole) => search.change({ text }, whole),
    onRun: (text, sentence) => {
      const same = text === question.text;
      ran.current = { before: answer, text, how: "cypher", folded: false };
      search.run({ text, sentence: sentence ?? (same ? question.sentence : null) });
    },
    onEverywhere: () => {
      ran.current = { before: answer, text: question.text, how: "cypher", folded: false };
      search.run({ drives: null, under: null });
    },
    // The same text asked of another place is another query.
    running:
      search.asking?.how === "cypher" && samePlace(search.asking, question)
        ? search.asking.text
        : null,
    problem:
      mistaken?.question.text === question.text.trim() && samePlace(mistaken.question, question)
        ? mistaken.problem
        : null,
    vocabulary: help.vocabulary,
    check: help.check,
    titles: help.titles,
    onLeave,
    below,
  };

  const loadSearchTags = useCallback(async (): Promise<readonly TagOption[]> => {
    if (atlas != null) return atlas.tags(hidden ?? NO_HIDDEN, question.drives);
    return help.vocabulary?.tags.map(({ text, count }) => ({ text, count })) ?? [];
  }, [atlas, hidden, question.drives, help.vocabulary]);

  // Beside a query that is written it empties the field; anywhere else it ends the search.
  const writing = cypher && unfolded;
  const clear = (
    <button
      type="button"
      className="journey-search-clear"
      aria-label={writing ? "Empty the query" : "Clear search"}
      title={writing ? "Empty the query" : undefined}
      onClick={() => {
        cancelDraftTimer();
        resetComposition();
        setLocalDraft("", false);
        if (writing) search.drop();
        else search.end();
        if (unfolded) wanted.current = { query: writing };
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
      onMouseDown={onMouseDown}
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
      {writing ? (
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
                aria-description={limited ?? undefined}
                aria-busy={waiting}
                placeholder={`Search ${limited ?? within}`}
                maxLength={MAX_ASKED}
                spellCheck={false}
                autoComplete="off"
                value={draft}
                onChange={(event) => {
                  const nextText = event.target.value;
                  const prevText = draftRef.current;
                  setLocalDraft(nextText, true);
                  if (nextText.trim() !== "") onTyping?.();
                  if (!unfolded) search.unfold();
                  if (
                    composingRef.current ||
                    (event.nativeEvent as InputEvent | undefined)?.isComposing === true
                  ) {
                    cancelDraftTimer();
                    return;
                  }
                  scheduleDraft(nextText, prevText);
                }}
                onKeyDown={onKeyDown}
                onCompositionStart={() => {
                  composingRef.current = true;
                  preComposeRef.current = draftRef.current;
                  cancelDraftTimer();
                  barCommands.onCompositionStart();
                }}
                onCompositionEnd={(event) => {
                  composingRef.current = false;
                  barCommands.onCompositionEnd();
                  const finalText = event.currentTarget.value;
                  if (finalText !== draftRef.current || !dirtyRef.current) {
                    setLocalDraft(finalText, true);
                  }
                  scheduleDraft(finalText, preComposeRef.current);
                }}
                onPaste={onPaste}
              />
            )}
          </span>
          <span className="journey-search-end" data-grow="end">
            {(waiting || (answer !== null && answer.slow.length > 0)) && (
              <span className="journey-search-waiting">Searching…</span>
            )}
            {empty && limited === null ? <kbd className="journey-kbd">{chord}</kbd> : clear}
          </span>
        </div>
      )}
      {unfolded && (
        <div className="journey-search-how">
          <Tabs id={tabs} controls={sheet} how={question.how} queries={help.queries} onPick={how} />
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
          {cypher && search.dropped !== null && (
            <button
              type="button"
              className="journey-search-offer"
              title={search.dropped}
              onClick={() => {
                wanted.current = { query: true };
                search.putBack();
              }}
            >
              Put back what you wrote
            </button>
          )}
        </div>
      )}
      {unfolded && (
        <div
          id={sheet}
          role="tabpanel"
          aria-labelledby={`${tabs}-${question.how}`}
          className="journey-search-sheet"
        >
          {barCommands.dictation}
          {barCommands.menu}
          <Where
            question={question}
            drives={drives}
            current={current}
            notice={notice}
            onNotice={setNotice}
            onChange={(part) => {
              cancelDraftTimer();
              if (!cypher && part.text === undefined && dirtyRef.current) {
                const text = draftRef.current;
                dirtyRef.current = false;
                search.change({ text, ...part }, { now: true });
              } else {
                search.change(part);
              }
            }}
            propertiesCalled={help.propertiesCalled}
            TagInput={faceFilter?.TagInput ?? null}
            loadTags={
              (atlas != null ? atlas.queries : help.vocabulary != null) ? loadSearchTags : undefined
            }
          />
          {cypher && <div ref={setBelow} className="journey-cypher" />}
          {empty && !cypher && (
            <Before
              recent={search.recent}
              drives={drives}
              questions={help.queries ? help.questions : []}
              onPick={pick}
              onAsk={({ query, parts }) => {
                wanted.current = { query: true };
                search.setHow("cypher");
                const sentence = parts.map((part) => part.text).join("");
                // The panel goes to its first blank when there is one.
                search.change({ text: query, sentence });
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
  queries,
  onPick,
}: {
  id: string;
  controls: string;
  how: SearchQuestion["how"];
  queries: boolean;
  onPick(how: SearchQuestion["how"], from: "press" | "arrow"): void;
}) {
  const list = useRef<HTMLDivElement>(null);
  // Where no query is answered, a kept one still stands under its own name.
  const ways = queries ? HOW : HOW.filter(({ id }) => id !== "cypher" || id === how);
  return (
    <div
      ref={list}
      role="tablist"
      aria-label="How to search"
      className="journey-search-tabs"
      onKeyDown={(event) => {
        const at = ways.findIndex((one) => one.id === how);
        const to =
          event.key === "ArrowRight"
            ? (at + 1) % ways.length
            : event.key === "ArrowLeft"
              ? (at + ways.length - 1) % ways.length
              : event.key === "Home"
                ? 0
                : event.key === "End"
                  ? ways.length - 1
                  : -1;
        if (to < 0 || event.ctrlKey || event.metaKey || event.altKey) return;
        event.preventDefault();
        event.stopPropagation();
        onPick(ways[to].id, "arrow");
        list.current?.querySelectorAll<HTMLElement>('[role="tab"]')[to]?.focus();
      }}
    >
      {ways.map((one) => (
        <button
          key={one.id}
          id={`${id}-${one.id}`}
          type="button"
          role="tab"
          aria-selected={one.id === how}
          aria-controls={one.id === how ? controls : undefined}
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

/**
 * Where to search: every drive, unless the person narrows it here (E05-REQ-02). A query says for
 * itself what it looks for, so it has only the chips that say where.
 */
function Where({
  question,
  drives,
  current,
  notice,
  onNotice,
  onChange,
  propertiesCalled,
  TagInput,
  loadTags,
}: {
  question: SearchQuestion;
  drives: readonly DomainVm[];
  current: { id: string; title: string } | null;
  notice: string | null;
  onNotice(notice: string | null): void;
  onChange(part: Partial<SearchQuestion>): void;
  propertiesCalled(written: string): Promise<string[]>;
  TagInput: NonNullable<ReturnType<typeof FACE_FILTER.get>>["TagInput"] | null;
  loadTags?: () => Promise<readonly TagOption[]>;
}) {
  const { under, kind, priorities, tags, properties } = question;
  const excludedTags = question.excludedTags ?? [];
  const latest = useRef(properties);
  latest.current = properties;
  const latestTags = useRef({ tags, excludedTags });
  latestTags.current = { tags, excludedTags };
  const whereRef = useRef<HTMLDivElement>(null);
  const refocusTag = useRef<string | null>(null);
  const fallbackTagRef = useRef<HTMLInputElement>(null);
  const tagHandoff = useRef<{
    value: string;
    focused: boolean;
    start: number | null;
    end: number | null;
  } | null>(null);
  if (TagInput === null) {
    tagHandoff.current = null;
  } else if (fallbackTagRef.current !== null && tagHandoff.current === null) {
    const el = fallbackTagRef.current;
    tagHandoff.current = {
      value: el.value,
      focused: document.activeElement === el,
      start: el.selectionStart,
      end: el.selectionEnd,
    };
  }
  useEffect(() => {
    if (TagInput !== null) tagHandoff.current = null;
  }, [TagInput]);
  useLayoutEffect(() => {
    const tag = refocusTag.current;
    if (tag === null) return;
    refocusTag.current = null;
    const buttons = whereRef.current?.querySelectorAll<HTMLButtonElement>("[data-tag-toggle]");
    if (buttons === undefined) return;
    for (const button of buttons) {
      if (button.dataset.tagToggle === tag) {
        button.focus({ preventScroll: true });
        break;
      }
    }
  });
  const cypher = question.how === "cypher";
  const change = (part: Partial<SearchQuestion>) => {
    onNotice(null);
    onChange(part);
  };
  const addTag = (raw: string, exclude?: boolean) => {
    const cur = latestTags.current;
    const next = addTagFilter(cur, raw, exclude);
    if (next.tags !== cur.tags || next.excludedTags !== cur.excludedTags) {
      latestTags.current = { tags: next.tags, excludedTags: next.excludedTags };
      change({ tags: next.tags, excludedTags: next.excludedTags });
    }
    onNotice(next.notice);
    return next.notice === null;
  };
  const offered = drivesOffered(question, drives);
  const asked = question.drives ?? drives.map(driveKey);
  const toggle = (key: string) => {
    const next = offered
      .map(driveKey)
      .filter((one) => (one === key ? !asked.includes(key) : asked.includes(one)));
    const all =
      next.length === drives.length && drives.every((one) => next.includes(driveKey(one)));
    change({ drives: all ? null : next });
  };
  /** Nothing but the drives stands here. */
  const alone = cypher && under === null && current === null;
  if (alone && offered.length < 2) return null;
  return (
    <>
      {/* biome-ignore lint/a11y/useSemanticElements: a group of filter toggles, not a form's fieldset. */}
      <div
        ref={whereRef}
        role="group"
        aria-label="Where to search"
        className="journey-search-where"
        data-drives={alone ? "" : undefined}
      >
        {offered.length > 1 && (
          <>
            {offered.map((drive) => {
              const on = asked.includes(driveKey(drive));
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
                  onClick={() => toggle(driveKey(drive))}
                >
                  <DriveMark drive={drive} />
                  {drive.domain}
                </Chip>
              );
            })}
            {!alone && <span className="journey-search-rule" aria-hidden />}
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
        {!cypher && (
          <>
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
              <TagChip
                key={`#${tag}`}
                tag={tag}
                excluded={false}
                onToggle={() => {
                  const active = document.activeElement;
                  const hadFocus =
                    active instanceof HTMLElement && active.dataset.tagToggle === tag;
                  const cur = latestTags.current;
                  const next = toggleTagFilter(cur, tag, false);
                  if (next.tags !== cur.tags || next.excludedTags !== cur.excludedTags) {
                    if (hadFocus) refocusTag.current = tag;
                    latestTags.current = { tags: next.tags, excludedTags: next.excludedTags };
                    change({ tags: next.tags, excludedTags: next.excludedTags });
                  }
                  onNotice(next.notice);
                }}
                onRemove={() => {
                  const next = removeTagFilter(latestTags.current, tag, false);
                  latestTags.current = next;
                  change(next);
                }}
              />
            ))}
            {excludedTags.map((tag) => (
              <TagChip
                key={`-#${tag}`}
                tag={tag}
                excluded
                onToggle={() => {
                  const active = document.activeElement;
                  const hadFocus =
                    active instanceof HTMLElement && active.dataset.tagToggle === tag;
                  const cur = latestTags.current;
                  const next = toggleTagFilter(cur, tag, true);
                  if (next.tags !== cur.tags || next.excludedTags !== cur.excludedTags) {
                    if (hadFocus) refocusTag.current = tag;
                    latestTags.current = { tags: next.tags, excludedTags: next.excludedTags };
                    change({ tags: next.tags, excludedTags: next.excludedTags });
                  }
                  onNotice(next.notice);
                }}
                onRemove={() => {
                  const next = removeTagFilter(latestTags.current, tag, true);
                  latestTags.current = next;
                  change(next);
                }}
              />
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
            {TagInput !== null ? (
              <TagInput
                label="Only with a tag"
                placeholder="+ #tag"
                selectedTags={tags}
                excludedTags={excludedTags}
                loadTags={loadTags}
                surface="search"
                initialDraft={tagHandoff.current}
                onAdd={addTag}
              />
            ) : (
              <AddChip
                label="Only with a tag"
                placeholder="+ #tag"
                inputRef={fallbackTagRef}
                onAdd={addTag}
              />
            )}
            <AddChip
              label="Only with a property"
              placeholder="+ key=value"
              onAdd={(raw) => {
                const take = ({ list, notice }: Added) => {
                  if (list !== latest.current) change({ properties: list });
                  onNotice(notice);
                  return notice === null;
                };
                const added = withNamedProperty(() => latest.current, raw, propertiesCalled);
                return added instanceof Promise ? added.then(take) : take(added);
              }}
            />
          </>
        )}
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
  drives,
  questions,
  onPick,
  onAsk,
}: {
  recent: SearchState["recent"];
  drives: readonly DomainVm[];
  questions: readonly Question[] | null;
  onPick(question: SearchQuestion): void;
  onAsk(question: Question): void;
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
              const said = question.sentence ?? question.text.replace(/\s+/g, " ");
              // Two that say the same are told apart by where and for what they were asked.
              const narrowed = namedFilters(question, drives).map(({ label }) => label);
              return (
                <li key={JSON.stringify(question)}>
                  <button
                    type="button"
                    className="journey-search-item"
                    title={[said, ...narrowed].join(" · ")}
                    onClick={() => onPick(question)}
                  >
                    <span
                      className={cn(
                        "journey-search-said",
                        query && !question.sentence && "journey-search-code",
                      )}
                    >
                      {said}
                    </span>
                    {narrowed.length > 0 && (
                      <span className="journey-search-limits">{narrowed.join(", ")}</span>
                    )}
                    <small>
                      {query ? plural(found, "row", "rows") : `${found.toLocaleString("en")} found`}
                    </small>
                  </button>
                </li>
              );
            })}
          </ul>
        )}
      </section>
      {questions?.length !== 0 && (
        <section aria-labelledby={askId}>
          <h3 id={askId}>Ask the graph</h3>
          {questions === null ? (
            <p className="journey-search-quiet">Reading the names in your drives…</p>
          ) : (
            <ul>
              {questions.map((question) => (
                <li key={question.id}>
                  <button
                    type="button"
                    className="journey-search-item"
                    onClick={() => onAsk(question)}
                  >
                    <span className="journey-search-said">
                      {question.parts.map(({ text, blank }) =>
                        blank ? <em key={text}>{text}</em> : <Fragment key={text}>{text}</Fragment>,
                      )}
                    </span>
                  </button>
                </li>
              ))}
            </ul>
          )}
        </section>
      )}
    </div>
  );
}
