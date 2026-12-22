/**
 * A relationship is a question (epic-journey-places, E06-REQ-32, JP/AD-11): an edge's name, pressed,
 * opens a small note at the edge that says the relation, takes the person to either end, and asks
 * the drive what else is so related. The map stays where it is.
 *
 * A question is Cypher over the drive's own node ids, so it still asks about the same thing once
 * that is renamed. No title is ever written into a query: the plain sentence carries it.
 */
import "./relation.css";
import { File, FolderOpen, MapPin, Search } from "lucide-react";
import {
  type FocusEvent,
  type KeyboardEvent,
  type MouseEvent,
  useContext,
  useEffect,
  useLayoutEffect,
  useRef,
} from "react";
import type { DomainVm, GraphRiverNodeVm, GraphRiverStoneVm } from "@/lib/core/gen/operations";
import { type Atlas, driveKey } from "../atlas";
import { DriveLookContext, DriveMark } from "../drive-marks";
import { type DrawnEdge, relationSentence, verbOf } from "../river-edges";
import { NO_QUESTION, type SearchQuestion } from "../search-question";

export interface RelationEnd {
  /** The node's own id in the relation's drive; the map's id where the relation is in no drive. */
  id: string;
  title: string;
  link: string;
  /** The node's kind, or {@link PLACE_END} for a feature's stone. */
  kind: string;
}

export interface Relation {
  /** The edge's id on the map. */
  edge: string;
  /** As the edge is named: "Links to". */
  name: string;
  from: RelationEnd;
  to: RelationEnd;
  /** The drive whose graph holds it; `null` for what the map alone knows ("Found in", a place's tie). */
  drive: DomainVm | null;
}

/** An end that is no node: a feature's own stone. */
export const PLACE_END = "Place";

// ── From the map ─────────────────────────────────────────────────────────────────────────────

/** Every node drawn on the map, by its id there: the stones, their rows and the selected one. */
export function nodesOn(
  stones: readonly GraphRiverStoneVm[],
  selected?: GraphRiverNodeVm | null,
): Map<string, GraphRiverNodeVm> {
  const out = new Map<string, GraphRiverNodeVm>();
  if (selected != null) out.set(selected.id, selected);
  for (const { rows } of stones) for (const { node } of rows) out.set(node.id, node);
  for (const { node } of stones) out.set(node.id, node);
  return out;
}

/**
 * The relation `edge` draws; `null` when an end of it is not among `nodes`. A stone may be folders of
 * several drives: the relation is in the first drive on the map that has both ends, and there the
 * root of all drives is that drive.
 */
export function relationOf(
  edge: DrawnEdge,
  nodes: ReadonlyMap<string, GraphRiverNodeVm>,
  atlas: Pick<Atlas, "placesOf" | "isRoot" | "several">,
  hidden: readonly string[] = [],
): Relation | null {
  const [from, to] = [nodes.get(edge.from ?? ""), nodes.get(edge.to ?? "")];
  if (from === undefined || to === undefined) return null;
  const targets = atlas.placesOf(to.id);
  const drive =
    atlas
      .placesOf(from.id)
      .map((place) => place.drive)
      .find(
        (one) =>
          !hidden.includes(driveKey(one)) &&
          targets.some((place) => driveKey(place.drive) === driveKey(one)),
      ) ?? null;
  const end = ({ id, title, link, kind }: GraphRiverNodeVm): RelationEnd => {
    if (drive === null) return { id, title, link, kind };
    const own = atlas.placesOf(id).find((place) => driveKey(place.drive) === driveKey(drive));
    return {
      id: own?.id ?? id,
      title: atlas.several && atlas.isRoot(id) ? drive.domain : title,
      link,
      kind,
    };
  };
  return { edge: edge.id, name: edge.name, from: end(from), to: end(to), drive };
}

// ── What can be asked ────────────────────────────────────────────────────────────────────────

/** `text` as a query writes a string. */
const quoted = (text: string): string =>
  `'${text
    .replace(/[\\']/g, "\\$&")
    .replace(/\n/g, "\\n")
    .replace(/\r/g, "\\r")
    .replace(/\t/g, "\\t")}'`;

const oneLine = (title: string): string => title.replace(/\s+/g, " ").trim();

/**
 * The questions a relation raises, each for the search bar as if it had been picked there. They
 * answer with nodes alone, so the answer is a list; the pressed relation's own other end is in it,
 * whatever its kind.
 */
export function relationQuestions({
  name,
  from,
  to,
  drive,
}: Relation): { label: string; question: SearchQuestion }[] {
  if (drive === null) return [];
  const ask = (label: string, ...query: string[]) => ({
    label,
    question: {
      ...NO_QUESTION,
      text: query.join("\n"),
      how: "cypher" as const,
      sentence: label,
      drives: [driveKey(drive)],
    },
  });
  const [source, target] = [quoted(from.id), quoted(to.id)];
  const listed = ["RETURN DISTINCT thing", "ORDER BY thing.name"];
  if (name === "Links to") {
    return [
      ask(
        `Files linked from ${oneLine(from.title)}`,
        `MATCH (note {id: ${source}})-[:links_to]->(thing)`,
        ...listed,
      ),
      ask(
        `What links to ${oneLine(to.title)}`,
        `MATCH (thing)-[:links_to]->(note {id: ${target}})`,
        ...listed,
      ),
    ];
  }
  if (name === "Contains") {
    return [
      ask(
        `Everything in ${oneLine(from.title)}, at any depth`,
        `MATCH (folder {id: ${source}})-[:contains*]->(thing)`,
        ...listed,
      ),
      // By the item, not by the stone it is drawn under: the root of all drives leaves out the
      // folder that stands for a drive, and an item may be in several folders.
      ask(
        `What is beside ${oneLine(to.title)}`,
        `MATCH (item {id: ${target}})<-[:contains]-(folder)-[:contains]->(thing)`,
        ...listed,
      ),
    ];
  }
  return [];
}

// ── The note ─────────────────────────────────────────────────────────────────────────────────

/** The names of the edges drawn as a solid line (`river-edges.tsx`); every other is dashed. */
const SOLID: ReadonlySet<string> = new Set(["Contains", "Found in"]);

/** From the name to the note, past most of the veil's fading edge. */
const GAP = 14;
/** From the note to the edge of what it stands in. */
const INSET = 12;

function EndIcon({ end }: { end: RelationEnd }) {
  const Icon = end.kind === PLACE_END ? MapPin : end.kind === "Collection" ? FolderOpen : File;
  return <Icon aria-hidden />;
}

/** Whether a press lands on the map and on nothing that does something with it. */
const onScenery = (target: Element): boolean =>
  target.closest(".journey-map") !== null &&
  target.closest(
    ".journey-search, .journey-stone, .journey-spike-layer, button, a, input, select, textarea, [role='link']",
  ) === null;

/**
 * Keep the rest of the press now under way from the map: on the scenery it closes the note and does
 * nothing else, as it folds the search bar. Let through, it would deselect the row, whose links and
 * their names then go, with nowhere left for focus to return to.
 */
function endPress(): void {
  const press = new AbortController();
  const options = { capture: true, signal: press.signal };
  const hold = (event: Event) => {
    event.preventDefault();
    event.stopPropagation();
  };
  window.addEventListener("mousedown", hold, options);
  window.addEventListener(
    "click",
    (event) => {
      hold(event);
      press.abort();
    },
    options,
  );
  // A press that ended in no click is over when anything else begins.
  for (const next of ["pointerdown", "keydown"]) {
    window.addEventListener(next, () => press.abort(), options);
  }
}

export interface RelationNoteProps {
  relation: Relation;
  /** The name that was pressed: the note stands at it, and focus returns to it. */
  anchor: HTMLElement;
  onAsk(question: SearchQuestion): void;
  onGo(end: RelationEnd): void;
  onClose(): void;
}

/**
 * The note at an edge's name, placed over whatever positioned element holds it. It closes itself
 * before it asks or goes; Escape and a press elsewhere close it.
 */
export function RelationNote({ relation, anchor, onAsk, onGo, onClose }: RelationNoteProps) {
  const { from, name, to, drive } = relation;
  const several = useContext(DriveLookContext).atlas?.several !== false;
  const note = useRef<HTMLDivElement>(null);
  // The map the name is on, for the day the name has gone from it.
  const map = useRef(anchor.closest(".journey-map"));

  const close = () => {
    onClose();
    const back = anchor.isConnected
      ? anchor
      : map.current?.querySelector<HTMLElement>('[data-place="river"] [data-stone-button]');
    // Neither this nor the first focus may scroll the map to what it lands on.
    back?.focus({ preventScroll: true });
  };
  const closing = useRef(close);
  closing.current = close;

  const place = () => {
    const el = note.current;
    if (el === null) return;
    const room = (el.offsetParent ?? document.documentElement).getBoundingClientRect();
    const at = anchor.getBoundingClientRect();
    const within = (want: number, size: number, all: number) =>
      Math.max(INSET, Math.min(want, all - size - INSET));
    const below = at.bottom - room.top + GAP;
    const fits = below + el.offsetHeight + INSET <= room.height;
    const top = fits ? below : at.top - room.top - GAP - el.offsetHeight;
    const left = at.left + at.width / 2 - room.left - el.offsetWidth / 2;
    el.style.top = `${within(top, el.offsetHeight, room.height)}px`;
    el.style.left = `${within(left, el.offsetWidth, room.width)}px`;
  };
  const placing = useRef(place);
  placing.current = place;

  // Every frame may have moved the name, or taken its edge away.
  useLayoutEffect(() => {
    if (anchor.isConnected) placing.current();
    else closing.current();
  });

  useEffect(() => {
    const el = note.current;
    el?.querySelector("button")?.focus({ preventScroll: true });
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target as Element;
      if (el?.contains(target) || anchor.contains(target)) return;
      closing.current();
      if (event.button === 0 && onScenery(target)) endPress();
    };
    const onEscape = (event: globalThis.KeyboardEvent) => {
      if (event.key !== "Escape") return;
      // Escape answers this note only: the map's own ladder starts after it.
      event.preventDefault();
      event.stopPropagation();
      closing.current();
    };
    window.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("keydown", onEscape, true);
    const room = el?.offsetParent ?? null;
    const observer =
      room === null || typeof ResizeObserver === "undefined"
        ? null
        : new ResizeObserver(() => placing.current());
    if (room !== null) observer?.observe(room);
    return () => {
      window.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("keydown", onEscape, true);
      observer?.disconnect();
    };
  }, [anchor]);

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.altKey || event.ctrlKey || event.metaKey) return;
    // A plain key is the note's: on the map an arrow would travel under it.
    event.stopPropagation();
    if (event.key !== "Tab") return;
    const all = [...event.currentTarget.querySelectorAll("button")];
    const [last, first] = event.shiftKey
      ? [all[0], all[all.length - 1]]
      : [all[all.length - 1], all[0]];
    if (document.activeElement !== last) return;
    event.preventDefault();
    first?.focus({ preventScroll: true });
  };
  // A chord may take focus elsewhere (the search bar's): the note goes, and focus is left there.
  const onBlur = ({ currentTarget, relatedTarget: next }: FocusEvent<HTMLDivElement>) => {
    if (next !== null && next !== anchor && !currentTarget.contains(next)) onClose();
  };
  const press = (act: () => void) => (event: MouseEvent) => {
    event.stopPropagation();
    close();
    act();
  };
  const endButton = (end: RelationEnd) => (
    <button
      type="button"
      className="journey-relation-end"
      aria-label={`Go to ${oneLine(end.title)}`}
      title={end.title}
      onClick={press(() => onGo(end))}
    >
      <EndIcon end={end} />
      <span>{end.title}</span>
    </button>
  );
  const questions = relationQuestions(relation);

  return (
    <div
      ref={note}
      role="dialog"
      aria-label={relationSentence(from.title, name, to.title)}
      className="journey-relation"
      data-links={SOLID.has(name) ? undefined : ""}
      onKeyDown={onKeyDown}
      onBlur={onBlur}
      // A press on the note's own words is not one on the map under it.
      onClick={(event) => event.stopPropagation()}
    >
      {endButton(from)}
      <p className="journey-relation-name">
        <svg viewBox="0 0 16 26" aria-hidden="true">
          <path className="journey-relation-line" d="M8 0 V19" />
          <path className="journey-relation-tip" d="M4 18 H12 L8 26 Z" />
        </svg>
        <span>{verbOf(name)}</span>
      </p>
      {endButton(to)}
      {drive !== null && several && (
        <p className="journey-relation-drive">
          <DriveMark drive={drive} />
          <span>in {drive.domain}</span>
        </p>
      )}
      {questions.length > 0 && (
        <ul className="journey-relation-questions" aria-label="Questions">
          {questions.map(({ label, question }) => (
            <li key={label}>
              <button type="button" onClick={press(() => onAsk(question))}>
                <Search aria-hidden />
                <span>{label}</span>
              </button>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
