/**
 * Every drive this device opens, read as one map.
 *
 * The graph module answers about one domain at a time, and stays that way: no operation, row or
 * permission crosses a domain. This module asks each drive for its own part and lays the answers
 * side by side, so the River view walks one tree:
 *
 * - **one root** holds what is at the top of every drive. A drive whose graph root only wraps a
 *   folder of the drive's own name shows that folder's members there, never the folder;
 * - **folders of one module, of one topic or of one name** at one place in several drives are one
 *   stone ({@link sameFolder}). A file is never merged, and a drive's second such folder stays a
 *   stone of its own. What a topic only tags has its place elsewhere, and is one if it is one there;
 * - **an id** the view holds is this module's: a node's own id, or several joined for a merged
 *   stone. {@link Atlas.placesOf} says which drive and node an id stands for, and everything that
 *   reads one node, writes or opens a window asks it first.
 *
 * With one drive and no wrapping folder every read passes straight through, as it was before.
 *
 * What a drive answered is kept until that drive's revision moves ({@link Atlas.forget}).
 */
import { type CoreClient, isCoreError } from "@/lib/core";
import type {
  DomainVm,
  GraphCypherCellVm,
  GraphCypherProblemVm,
  GraphFindGroupVm,
  GraphFindHitVm,
  GraphFindInput,
  GraphFindOutput,
  GraphNodeTextVm,
  GraphPlacedNodeVm,
  GraphRiverBankVm,
  GraphRiverEdgeVm,
  GraphRiverNodeVm,
  GraphRiverOutput,
  GraphRiverPriority,
  GraphRiverRowVm,
  GraphRiverStoneVm,
  GraphSearchFileVm,
  GraphSearchHitVm,
  GraphSearchIndexVm,
  GraphSearchInput,
  GraphSearchMode,
  GraphSearchPartVm,
  GraphSearchReason,
  GraphStoneViewVm,
} from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import type { CypherVocabulary } from "./cypher/contract";
import { containsEdge, LINKS_TO } from "./river-edges";

/** The root's name when it holds several drives. */
export const ALL_DRIVES = "All drives";
/** By priority, as under every sort, and then by last updated (newest first; D-126). */
const BY_UPDATED = "updated";
/** By priority, as under every sort, and then by title. */
const BY_TITLE = "title";
/** After every `keeper:priority`: what has none follows what has one. */
const UNNUMBERED = 100;
/**
 * Journey's frame budget (RJ/AD-2): never more than nine stones — the river, the parent, and the
 * page's children and the selected row's source stones within the seven left.
 */
export const JOURNEY_BUDGET = 9;
/** The most child stones one page of `graph.river` answers. */
const MOST_CHILDREN = 5;
/** Members one page of `graph.find` answers: `graphFindPage`. */
const PAGE = 100;
/** The most source stones drawn for the selected row's incoming links. */
const MOST_SOURCES = 3;
/** The most things `graph.search` counts in one drive (its `MOST`): one more says there are more. */
const MOST_COUNTED = 1_000;
/** Between the ids of a merged stone; no node id holds it. */
const JOIN = "+";

const RANK: Record<GraphRiverPriority, number> = { high: 2, normal: 1, low: 0 };

/** One drive among the listed ones. */
export const driveKey = (drive: DomainVm): string => `${drive.server} ${drive.domain}`;
/** The domain a {@link driveKey} names, also of a drive this device does not list. */
export const domainOf = (key: string): string => key.slice(key.lastIndexOf(" ") + 1);

/** Two names are one when these are equal: case and spacing aside, the same. */
export const nameKey = (title: string): string =>
  title.normalize("NFC").trim().replace(/\s+/g, " ").toLowerCase();

/** What a folder is known by from one drive to another, its name last. No name holds a line break. */
const keysOf = ({ module, tag, title }: GraphRiverNodeVm): string[] => [
  ...(module == null ? [] : [`\n${module}`]),
  ...(tag == null ? [] : [`\n#${tag}`]),
  nameKey(title),
];

/** Whether two folders say they are two things: two modules, or else two topics. */
const apart = (a: GraphRiverNodeVm, b: GraphRiverNodeVm): boolean =>
  a.module != null && b.module != null
    ? a.module !== b.module
    : a.tag != null && b.tag != null && a.tag !== b.tag;

/**
 * Whether two folders of different drives, at one place, are one: they are of one module or of one
 * topic whatever their names, or of one name where they are not two modules or two topics.
 */
export const sameFolder = (a: GraphRiverNodeVm, b: GraphRiverNodeVm): boolean =>
  !apart(a, b) && keysOf(a).some((key) => keysOf(b).includes(key));

/**
 * Whether `node`, at the top of a drive's graph, is the drive's own folder: it has the root's name,
 * or that name and a remark in brackets ("makidrive (dysk)"). A module or a topic is never that.
 */
export function isDriveFolder(root: GraphRiverNodeVm, node: GraphRiverNodeVm): boolean {
  if (node.kind !== "Collection" || node.module != null || node.tag != null) return false;
  const [drive, folder] = [nameKey(root.title), nameKey(node.title)];
  return drive !== "" && (folder === drive || folder.startsWith(`${drive} (`));
}

/** `path` from a drive's graph root, without the folder that only repeats the drive. */
export function withoutDriveFolder<T extends GraphRiverNodeVm>(path: readonly T[]): T[] {
  const [root, folder, ...below] = path;
  if (root === undefined || folder === undefined) return [...path];
  return isDriveFolder(root, folder) ? [root, ...below] : [...path];
}

/** A node where it lives: its drive, and its id there. */
export interface Place {
  drive: DomainVm;
  id: string;
}

interface Member {
  drive: DomainVm;
  /** As its drive answered it. */
  node: GraphRiverNodeVm;
  /** What more the drive said of it where its folder was listed. */
  hit?: GraphFindHitVm;
  /** The topic that has it by its tag alone: its id. */
  topic?: string;
}

/** One stone: a collection of one drive, or those of several that are one ({@link sameFolder}). */
interface Group {
  id: string;
  /** In the drives' order; never two of one drive. */
  members: Member[];
  root: boolean;
}

/** Whether `group` is the root of several drives, which is no node of any. */
const isEvery = ({ root, members }: Group): boolean => root && members.length > 1;

/** The top of a drive's graph. */
interface Trunk {
  root: GraphRiverNodeVm;
  /** The folder that stands for the drive itself. */
  folder: GraphRiverNodeVm | null;
  /** Whether the graph root holds anything beside that folder. */
  rest: boolean;
}

/** What is known of a drive at one revision. */
interface Known {
  revision: string | null;
  trunk: Promise<Trunk> | null;
  children: Map<string, Promise<GraphFindHitVm[]>>;
  stones: Map<string, Promise<GraphRiverStoneVm>>;
  /** The way from the root to a folder a topic tags. */
  paths: Map<string, Promise<GraphRiverNodeVm[]>>;
  /** The domain's tags, read once per revision from `graph.vocabulary`. */
  tags: Promise<readonly TagOption[]> | null;
}

/** One tag offered for filtering, with how many active nodes carry it across the read drives. */
export interface TagOption {
  text: string;
  count: number;
}

/** A collection a stone reads its members from; `except` is a member drawn elsewhere. */
interface Foot extends Place {
  except?: string;
}

export interface AtlasAsk {
  /** An id of this atlas; `null` is the root. */
  focus: string | null;
  page: number;
  pageSize: number;
  minPriority: GraphRiverPriority;
  /** The row whose incoming links are drawn. */
  selected: string | null;
  /** Drives left out, by {@link driveKey}. */
  hidden: readonly string[];
}

/** What is in the current stone, as one drive has it written. */
export interface Overview {
  drive: DomainVm;
  said: GraphNodeTextVm;
}

/** A frame of the map: `graph.river`'s, with this atlas's ids. */
export interface AtlasFrame extends GraphRiverOutput {
  /** The current stone's overviews, one a drive that has one, in the drives' order. */
  overviews: readonly Overview[];
  /** The revision each drive was read at, by {@link driveKey}. */
  revisions: Readonly<Record<string, string>>;
  /** The drives whose part of this frame could not be read; one not on this device is no failure. */
  failed: readonly string[];
}

/** One hit with where it sits: its collection and the path from the root to it. */
export interface FinderHit {
  node: GraphRiverNodeVm;
  incoming: number;
  /** How many files are a variant of it (D-90): they stand under it, not beside it. */
  variants?: number;
  fileExtension?: string | null;
  collection: GraphRiverNodeVm | null;
  path: GraphRiverNodeVm[];
  /** The module it lies in, as its drive has it. */
  module?: { drive: DomainVm; node: GraphRiverNodeVm } | null;
  /** The topic listed has it by its tag alone, and does not contain it. */
  tagged?: boolean;
}

/** `graph.find`'s question over the map: `collection` is an id of this atlas. */
export type AtlasQuestion = Omit<GraphFindInput, "target"> & { hidden?: readonly string[] };

export interface AtlasAnswer {
  hits: FinderHit[];
  count: number;
  next: string | null;
  /** The drives that could not answer: what they hold is not among the hits. */
  failed: readonly string[];
}

/** A collection a question names, by an id this atlas gave or an earlier session's. */
export interface NamedUnder {
  id: string;
  title?: string;
  /** The drive of each part of `id`, by {@link driveKey}: an id alone does not say it. */
  drives?: readonly string[];
}

/** Where a question of the bar is asked (JS/AD-7). */
export interface AskedWhere {
  /**
   * The drives asked, by {@link driveKey}, on the map or not; `null` is every drive on the map,
   * those that are not on this device yet too.
   */
  drives: readonly string[] | null;
  /** The drives off the map. */
  hidden: readonly string[];
  /** Only under this collection: of the drives it is in alone, on the map or not. */
  under: NamedUnder | null;
}

/** What the search bar asks of the map. */
export interface AtlasSearch extends AskedWhere {
  text: string;
  mode: GraphSearchMode;
  kind: string | null;
  priorities: GraphRiverPriority[];
  tags: string[];
  excludedTags?: string[];
  properties: string[];
  limit: number;
  after?: string | null;
}

/** One hit of the bar: a node where it sits, or a file with no node. */
export interface SearchHit {
  /** Its own among the hits: the node's id, or the file's entry in its drive. */
  id: string;
  drive: DomainVm;
  placed: FinderHit | null;
  file: GraphSearchFileVm | null;
  score: number;
  reasons: readonly GraphSearchReason[];
  title: readonly GraphSearchPartVm[];
  passage: readonly GraphSearchPartVm[];
}

/** What came of asking the drives, beside what they answered. */
export interface AskedOf {
  /** The drives that could not answer. */
  failed: readonly string[];
  /** The drives that are not on this device yet: no failure, and asked again once they are. */
  away: readonly string[];
  /** The collection asked under is gone, as its own drive says: everything was asked. */
  underGone: boolean;
  /** The drives that have not answered yet: this is what the others found, and all of it follows. */
  slow?: readonly string[];
}

/** Told what some drives found while others are still searched. */
export type SoFar<T> = (found: T) => void;

/** The tops of the drives, for answers that are laid with them ({@link Atlas.topFor}). */
export interface Tops {
  /** `answer`, of `drive`, once its top is read too. */
  beside<T>(drive: DomainVm, answer: Promise<T>): Promise<T>;
  /** When the answers of all of `asked` can be laid. */
  laid(asked: readonly DomainVm[]): Promise<void>;
  /** When the drives were waited for together long enough. */
  moment: Promise<void>;
}

export interface AtlasFound extends AskedOf {
  hits: SearchHit[];
  count: number;
  next: string | null;
  /** There are more than {@link count}: a drive stopped counting. */
  beyond?: boolean;
  /** The drives something was found in. */
  drives: readonly string[];
  /** How far the asked drives' indexes are, as one; `null` when no drive said. */
  index: GraphSearchIndexVm | null;
}

/** One drive's rows of a query's answer. */
export interface CypherPart {
  drive: DomainVm;
  columns: readonly string[];
  rows: readonly (readonly GraphCypherCellVm[])[];
  /** There are more rows than these. */
  truncated: boolean;
  elapsedMs: number;
}

/** A drive that did not run a query another ran. */
export interface CypherApart {
  domain: string;
  /** The name in the query that is not in this drive; `null` when it was something else. */
  lacks: string | null;
  /** Why, as the drive says it. */
  why: string;
  /** It may answer when it is asked again: it was stopped, or busy. */
  again: boolean;
}

/** What is wrong with a query. */
export interface CypherMistake extends GraphCypherProblemVm {
  /** Nothing is where it is not narrowed: the name it lacks is elsewhere on the map. */
  narrowed?: boolean;
}

export interface CypherAnswer extends AskedOf {
  /** The drives that ran the query, in the map's order. */
  parts: CypherPart[];
  /** Those that could not, unless that is the mistake in the query ({@link problem}). */
  apart: CypherApart[];
  /** Whether a node of `drive`'s rows is under the collection asked under, when there is one. */
  isUnder(drive: DomainVm, node: GraphPlacedNodeVm): boolean;
  /** What is wrong with the query, when every drive says that something is. */
  problem: CypherMistake | null;
  /** What the drives say of their rows, each once: that a search in it may have missed some. */
  notes: readonly string[];
}

/** A query, and where it is run. */
export interface CypherAsk extends AskedWhere {
  query: string;
  /** The most rows of each drive. */
  limit: number;
  /** The same when it is narrowed to a collection: those are kept of what the query finds. */
  limitUnder: number;
}

/** What asks a query, in a chunk of its own. */
export const byQuery = () => import("./atlas-cypher");

/** What a drive's refusal is: not on this device, the collection is not there, or a failure. */
type Refusal = "away" | "gone" | "failed";

/** Where a question goes: each drive with the collection it is narrowed to there, if any. */
export interface Scope {
  places: { drive: DomainVm; collection: string | null }[];
  away: string[];
  /** The drives that could not say where the collection is, and why. */
  failed: ReadonlyMap<string, unknown>;
}

/** One drive's part of a question. */
interface Part<I = Omit<GraphFindInput, "target">> {
  drive: DomainVm;
  except?: string;
  input: I;
  /** Not asked of the drive: the map's own folders, all of them. */
  folders?: readonly FinderHit[];
}

/** One page of a drive, as {@link Atlas.merge} lays it among the others'. */
interface Laid<H> {
  /** The hits in their drive's order, each with its own id there, as the map knows them by now. */
  hits(): { own: string; hit: H }[];
  count: number;
  next: string | null;
}

/** How far one drive's answers were taken: the page read next, and what of it was given already. */
interface Taken {
  /** Its `after`: `""` is the first page, `null` once everything was given, or it refused. */
  at: string | null;
  /** It refused: its answers have no place among the others' until all of it is read again. */
  refused?: Refusal;
  given: string[];
  /** How many hits the drive counted. */
  count: number;
}

/**
 * Where a search over several drives stands, each by {@link partKey}: a drive that comes or goes
 * between two pages is no other drive's place.
 */
interface Cursor {
  parts: Record<string, Taken>;
  /** Hits counted that are no row of their own. */
  dropped: number;
  /** The drives that could not be asked at all, by domain. */
  unsaid?: readonly string[];
  /** The stones of several drives given so far: each drive may have it on another page. */
  merged: string[];
  /** What the first page was sorted by: a drive that comes back on a later one changes nothing. */
  view?: Sorted;
}

const partKey = ({ drive, input }: Part<{ collection?: string | null }>): string =>
  `${driveKey(drive)} ${input.collection ?? ""}`;

/** An ask, and the drives that failed it so far. */
interface Asking extends AtlasAsk {
  failed: Set<string>;
}

/** One drive's part of a stone. */
interface StonePart {
  drive: DomainVm;
  stone: GraphRiverStoneVm;
}

/** A frame as it is drawn, before it says what was read for it. */
type Drawn = GraphRiverOutput & Pick<AtlasFrame, "overviews">;

export const logPart = logFailure("journey.atlas");

/** Whether the graph module says a node, or the drive it was asked of, is not there. */
export const isGone = (error: unknown): boolean => isCoreError(error) && error.code === "NOT_FOUND";

/** Why a drive's graph is not on this device, as the Core API answers it. */
export function notHere(error: unknown): boolean {
  return (
    isCoreError(error) &&
    (error.reason === "graph_unavailable" || error.reason === "unknown_domain")
  );
}

/**
 * `make` for each of `items`, one drive's: the answers there are, in order. A drive that fails is
 * logged and named in `failed`; when all of them fail, so does this. `soFar` is told of those there
 * are while others take long ({@link meanwhile}).
 */
export async function each<I extends { drive: DomainVm }, T>(
  items: readonly I[],
  failed: Set<string>,
  make: (item: I) => Promise<T>,
  soFar?: { moment: Promise<void>; tell(answers: readonly T[], slow: string[]): void },
): Promise<T[]> {
  const asked = items.map(make);
  if (soFar !== undefined) {
    meanwhile(asked, soFar.moment, (answers, slow) =>
      soFar.tell(
        answers,
        slow.map((at) => items[at].drive.domain),
      ),
    );
  }
  const settled = await Promise.allSettled(asked);
  const out: T[] = [];
  const reasons: unknown[] = [];
  settled.forEach((one, index) => {
    if (one.status === "fulfilled") out.push(one.value);
    else {
      reasons.push(one.reason);
      failed.add(items[index].drive.domain);
    }
  });
  if (out.length === 0 && reasons.length > 0) throw reasons[0];
  for (const reason of reasons) logPart(reason);
  return out;
}

/** How long all drives are waited for from the asking, before what some of them found is shown. */
export const TOGETHER_MS = 300;

const later = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

/**
 * While some of `asked` take longer than `moment`: `tell` what the others answered by now and which
 * are on their way, by their places, and again whenever one more is done. Never once all are: the
 * caller has everything then.
 */
function meanwhile<T>(
  asked: readonly Promise<T>[],
  moment: Promise<void>,
  tell: (there: readonly T[], slow: readonly number[]) => void,
): void {
  const there = new Map<number, T>();
  const slow = new Set(asked.keys());
  let late = false;
  const say = () => {
    if (!late || there.size === 0 || slow.size === 0) return;
    const inOrder = [...there].sort(([a], [b]) => a - b).map(([, answer]) => answer);
    tell(inOrder, [...slow]);
  };
  moment
    .then(() => {
      late = true;
      say();
    })
    .catch(logPart);
  const over = (at: number) => {
    slow.delete(at);
    say();
  };
  asked.forEach((one, at) => {
    one
      .then(
        (answer) => {
          there.set(at, answer);
          over(at);
        },
        () => over(at),
      )
      .catch(logPart);
  });
}
/**
 * One collection's hits, each with the module it lies in. The list of a topic says it of each; what
 * any other folder holds lies in the nearest module on the way to it, which the folder may be.
 */
const lying = ({ collection, path, hits }: GraphFindGroupVm): GraphFindHitVm[] => {
  if (collection?.tag != null) return hits;
  const module = [...path].reverse().find((node) => node.module != null);
  return hits.map((hit) => ({ ...hit, module }));
};

const numberOf = (node: GraphRiverNodeVm): number => node.priority_number ?? UNNUMBERED;

const byText = (a: string, b: string): number => (a < b ? -1 : a > b ? 1 : 0);

/** How two nodes of one priority stand under `sort`; 0 when it cannot say across drives. */
function compareBy(sort: string, a: GraphRiverNodeVm, b: GraphRiverNodeVm): number {
  if (sort === "updated") {
    const [x, y] = [a.updated_ms, b.updated_ms];
    if (x == null || y == null) {
      return x == null && y == null ? byText(a.title, b.title) : x == null ? 1 : -1;
    }
    return (x < y ? 1 : x > y ? -1 : 0) || byText(a.title, b.title);
  }
  if (sort === "title") return byText(a.title, b.title);
  if (sort !== "date") return 0;
  const [x, y] = [a.date ?? "", b.date ?? ""];
  if (x === "" || y === "") return x === y ? byText(a.title, b.title) : x === "" ? 1 : -1;
  return byText(y, x) || byText(a.title, b.title);
}

/** A stone's sort, passed to every drive in a multi-drive merge so pages share one order. */
type Sorted = Pick<GraphStoneViewVm, "sort" | "sort_chosen">;
const asked = (view: Sorted) => view.sort;

/** Two nodes as every list of the map has them: by priority, lower first, then `sort`. */
const compareIn = (sort: string, a: GraphRiverNodeVm, b: GraphRiverNodeVm): number =>
  numberOf(a) - numberOf(b) || compareBy(sort, a, b);

/** Two hits of one question: those `sort` leaves equal by id, as a drive orders its own. */
const compareHits = (sort: string, a: GraphRiverNodeVm, b: GraphRiverNodeVm): number =>
  compareIn(sort, a, b) || byText(a.id, b.id);

/**
 * Lay `next` into `list`, both in their drive's order: a stone in both keeps its place, and what
 * only `next` has goes before the next stone they share, else at the end.
 */
export function weave<T>(list: readonly T[], next: readonly T[]): T[] {
  const out = [...list];
  let waiting: T[] = [];
  for (const item of next) {
    const at = out.indexOf(item);
    if (at < 0) {
      waiting.push(item);
      continue;
    }
    out.splice(at, 0, ...waiting);
    waiting = [];
  }
  return [...out, ...waiting];
}

export class Atlas {
  /** What each id this atlas gave stands for; a merged stone's id is its members' joined. */
  private readonly places = new Map<string, Place>();
  private readonly known = new Map<string, Known>();
  /** The stone a collection belongs to, as last listed. */
  private groups = new Map<string, Group>();
  /** The stones at the top of several drives, as last listed. */
  private top: ReadonlySet<Group> = new Set();
  /** The stone of a folder a topic only tags, under that topic: by the topic's id and its own. */
  private loose = new Map<string, Group>();
  /** Each drive's top, once read. */
  private readonly trunks = new Map<string, Trunk>();
  /** Every stone given an id, by it. */
  private readonly stones = new Map<string, Group>();
  private rootGroup: Group | null = null;
  /** The drives whose graph could not be read, and why: not asked again until forgotten. */
  readonly absent = new Map<string, unknown>();
  /** The last frame's path, from the root to its current stone. */
  private path: GraphRiverNodeVm[] = [];

  constructor(
    readonly client: Pick<CoreClient, "call">,
    readonly drives: readonly DomainVm[],
    /** Whether the drives here answer Cypher (`JourneyShell.queries`). */
    readonly queries = true,
  ) {}

  /** Whether the map holds more than one drive: only then does it say which one a thing is in. */
  get several(): boolean {
    return this.drives.length > 1;
  }

  /** The listed drives whose graph could not be read when the root was. */
  get missing(): readonly DomainVm[] {
    return this.drives.filter((drive) => this.absent.has(driveKey(drive)));
  }

  /** Whether `drive` is missing though its graph is here: it could not be read. */
  unreadable(drive: DomainVm): boolean {
    const why = this.absent.get(driveKey(drive));
    return why !== undefined && !notHere(why);
  }

  /** The id this atlas gives node `id` of `drive`. Two drives never share one. */
  idOf(drive: DomainVm, id: string): string {
    const place = this.places.get(id);
    const own =
      place === undefined || driveKey(place.drive) === driveKey(drive)
        ? id
        : `${id}@${drive.domain}@${drive.server}`;
    if (!this.places.has(own)) this.places.set(own, { drive, id });
    return own;
  }

  /** The nodes `id` stands for, in the drives' order; none for an id this atlas never gave. */
  placesOf(id: string): Place[] {
    return id.split(JOIN).flatMap((one) => this.places.get(one) ?? []);
  }

  /** The drives `id` is in. */
  drivesOf(id: string): DomainVm[] {
    return this.placesOf(id).map((place) => place.drive);
  }

  /** The folder `name` at the top of each drive that has one. */
  async topFolder(name: string): Promise<Place[]> {
    const under = await this.under(await this.root());
    const at = under.find(({ members }) =>
      members.some(({ node }) => nameKey(node.title) === nameKey(name)),
    );
    return at?.members.map(({ drive, node }) => ({ drive, id: node.id })) ?? [];
  }

  isRoot(id: string): boolean {
    return this.rootGroup?.id === id;
  }

  /** The folders something new in `id` goes to, one a drive: at the root, the drive's own folder. */
  foldersOf(id: string): Place[] {
    return this.placesOf(id).map((place) => {
      const trunk = this.trunks.get(driveKey(place.drive));
      return trunk !== undefined && trunk.root.id === place.id && trunk.folder !== null
        ? { drive: place.drive, id: trunk.folder.id }
        : place;
    });
  }

  /**
   * Where the rules of `id` are written, one place a drive: at the root the graph's own, which stands
   * above all of it, also where the stone is the drive's folder.
   */
  rulesOf(id: string): Place[] {
    return this.placesOf(id).map((place) => {
      const trunk = this.trunks.get(driveKey(place.drive));
      return trunk?.folder?.id === place.id ? { drive: place.drive, id: trunk.root.id } : place;
    });
  }

  /**
   * Drop what was read of `drive`, or of every drive, and which folders are one stone: those are
   * listed again. But at the top what other drives alone share stands, for nobody waits for a slow
   * drive to say it of them ({@link topFor}), and the top is listed first whatever is asked.
   */
  forget(drive?: DomainVm): void {
    if (drive === undefined) {
      this.known.clear();
      this.absent.clear();
      this.groups = new Map();
      this.loose = new Map();
      return;
    }
    this.known.delete(driveKey(drive));
    this.absent.delete(driveKey(drive));
    const others = ({ members }: Group) =>
      members.every((one) => driveKey(one.drive) !== driveKey(drive));
    this.groups = new Map(
      [...this.groups].filter(([, group]) => this.top.has(group) && others(group)),
    );
    this.loose = new Map();
  }

  // ── What one drive answers ───────────────────────────────────────────────────────────────

  private of(drive: DomainVm): Known {
    const key = driveKey(drive);
    let known = this.known.get(key);
    if (known === undefined) {
      known = {
        revision: null,
        trunk: null,
        children: new Map(),
        stones: new Map(),
        paths: new Map(),
        tags: null,
      };
      this.known.set(key, known);
    }
    return known;
  }

  /** An answer read at another revision than what is kept: that is out of date. */
  private noted(drive: DomainVm, revision: string): void {
    const known = this.of(drive);
    if (known.revision !== null && known.revision !== revision) this.forget(drive);
    this.of(drive).revision = revision;
  }

  private async read(
    drive: DomainVm,
    ask: {
      focus: string | null;
      page?: number;
      pageSize?: number;
      budget?: number;
      minPriority: GraphRiverPriority;
      selected?: string | null;
      sort?: string;
    },
  ): Promise<GraphRiverOutput> {
    const frame = await this.client.call("graph.river", {
      target: { server: drive.server, domain: drive.domain },
      focus: ask.focus,
      layout: "journey",
      min_priority: ask.minPriority,
      sort: ask.sort,
      // Only while Show incoming is on: Rust then draws the sources and shrinks the child page.
      ...(ask.selected == null ? {} : { selected: ask.selected }),
      budget: ask.budget ?? JOURNEY_BUDGET,
      page: ask.page ?? 0,
      page_size: ask.pageSize ?? 1,
    });
    this.noted(drive, frame.revision);
    return frame;
  }

  private find(drive: DomainVm, input: Omit<GraphFindInput, "target">): Promise<GraphFindOutput> {
    return this.client.call("graph.find", {
      ...input,
      target: { server: drive.server, domain: drive.domain },
    });
  }

  /** Keep `made` under `key` until the drive moves; a failure is not kept. */
  private keep<T>(map: Map<string, Promise<T>>, key: string, make: () => Promise<T>): Promise<T> {
    let kept = map.get(key);
    if (kept === undefined) {
      kept = make();
      map.set(key, kept);
      kept.catch(() => {
        if (map.get(key) === kept) map.delete(key);
      });
    }
    return kept;
  }

  /** The member collections of `id`, in `sort`'s order, defaulting to `updated` so sort-agnostic
   *  callers (`readTop`, `ownTop`, `locate`, `trunkFrom`, `topFolder`) share cache entries with `seen`. */
  private childrenOf(
    drive: DomainVm,
    id: string,
    sort: string = BY_UPDATED,
  ): Promise<GraphFindHitVm[]> {
    return this.keep(this.of(drive).children, `${sort} ${id}`, async () => {
      const out: GraphFindHitVm[] = [];
      let after: string | null = null;
      do {
        const page: GraphFindOutput = await this.find(drive, {
          collection: id,
          direct: true,
          kind: "Collection",
          limit: PAGE,
          sort,
          ...(after === null ? {} : { after }),
        });
        out.push(...page.groups.flatMap(lying));
        after = page.next ?? null;
      } while (after !== null);
      return out;
    });
  }

  /** Collection `id` alone, as its drive draws it. */
  private stoneOf(
    drive: DomainVm,
    id: string,
    minPriority: GraphRiverPriority,
    sort?: string,
  ): Promise<GraphRiverStoneVm> {
    return this.keep(this.of(drive).stones, `${minPriority} ${sort} ${id}`, async () => {
      const frame = await this.read(drive, { focus: id, budget: 1, minPriority, sort });
      const stone = frame.stones.find((one) => one.node.id === id);
      if (stone === undefined) throw new Error("graph.river framed another node");
      return stone;
    });
  }

  /** The top of `drive`, from a frame of its graph root. */
  private async trunkFrom(drive: DomainVm, frame: GraphRiverOutput): Promise<Trunk> {
    const current = frame.stones.find((stone) => stone.node.id === frame.focus);
    const root = frame.path[0] ?? current?.node;
    if (root === undefined || current === undefined) throw new Error("a drive without a root");
    const bank = frame.banks.find((one) => one.owner === frame.focus);
    const drawn = frame.stones.filter((stone) => stone.role === "child").map((stone) => stone.node);
    const all =
      bank !== undefined && bank.total > drawn.length
        ? (await this.childrenOf(drive, root.id)).map(({ node }) => node)
        : drawn;
    // Beside a "tgdrive (old)", `tgdrive` is the drive's.
    const folder =
      all.find(
        (node) => isDriveFolder(root, node) && nameKey(node.title) === nameKey(root.title),
      ) ??
      all.find((node) => isDriveFolder(root, node)) ??
      null;
    const trunk = {
      root,
      folder,
      rest: folder !== null && current.collections + current.entries > 1,
    };
    this.trunks.set(driveKey(drive), trunk);
    this.idOf(drive, root.id);
    if (folder !== null) this.idOf(drive, folder.id);
    return trunk;
  }

  private trunkOf(drive: DomainVm): Promise<Trunk> {
    const known = this.of(drive);
    if (known.trunk !== null) return known.trunk;
    const made = this.read(drive, {
      focus: null,
      pageSize: MOST_CHILDREN,
      minPriority: "low",
    }).then((frame) => this.trunkFrom(drive, frame));
    known.trunk = made;
    made.catch(() => {
      if (known.trunk === made) known.trunk = null;
    });
    return made;
  }

  // ── Stones across drives ─────────────────────────────────────────────────────────────────

  private groupOf(members: Member[], root = false): Group {
    const id = members.map(({ drive, node }) => this.idOf(drive, node.id)).join(JOIN);
    const group = { id, members, root };
    this.stones.set(id, group);
    return group;
  }

  /** The root: every listed drive whose graph is here. */
  private async root(): Promise<Group> {
    const here = this.drives.filter((drive) => !this.absent.has(driveKey(drive)));
    if (here.length === 0) throw [...this.absent.values()][0];
    const tops = await Promise.all(
      here.map((drive) =>
        this.trunkOf(drive).then(
          (trunk) => [{ drive, node: trunk.root }],
          (error: unknown) => {
            if (!notHere(error)) logPart(error);
            this.absent.set(driveKey(drive), error);
            return [];
          },
        ),
      ),
    );
    if (tops.flat().length === 0) throw [...this.absent.values()][0];
    this.rootGroup = this.groupOf(tops.flat(), true);
    return this.rootGroup;
  }

  /** The collections `group` reads its members from, drives in `hidden` left out. */
  private feetOf(group: Group, hidden: readonly string[] = []): Foot[] {
    return group.members
      .filter(({ drive }) => !hidden.includes(driveKey(drive)))
      .flatMap(({ drive, node }): Foot[] => {
        const trunk = group.root ? this.trunks.get(driveKey(drive)) : undefined;
        if (trunk === undefined || trunk.folder === null) return [{ drive, id: node.id }];
        const folder = { drive, id: trunk.folder.id };
        return trunk.rest
          ? [folder, { drive, id: trunk.root.id, except: trunk.folder.id }]
          : [folder];
      });
  }

  /**
   * The stones under `group`: its drives' collections, those that are one ({@link sameFolder}) as
   * one, in the drives' orders by `sort` woven together, without the stones of `hidden` drives
   * alone. {@link Atlas.seen} lays them in the map's. `contained` leaves out what a topic only tags.
   */
  private async under(
    group: Group,
    failed = new Set<string>(),
    sort?: string,
    hidden: readonly string[] = [],
    contained = false,
  ): Promise<Group[]> {
    const lists = await each(this.feetOf(group), failed, async (foot) => {
      const hits = await this.childrenOf(foot.drive, foot.id, sort);
      const mine = hits.filter(
        ({ node, tagged }) => node.id !== foot.except && !(contained && tagged),
      );
      return { drive: foot.drive, id: this.idOf(foot.drive, foot.id), hits: mine };
    });
    const known = new Map<string, { members: Member[] }>();
    const stoneOf = new Map<GraphFindHitVm, { members: Member[] }>();
    // Modules find each other first, then topics; then a folder that is neither joins what has its
    // name. Which of a drive's own two it is, no sort decides: the stone has one id under every one.
    const rank = ({ module, tag }: GraphRiverNodeVm) => (module != null ? 0 : tag != null ? 1 : 2);
    const all = lists.flatMap(({ drive, id, hits }) =>
      [...hits]
        .sort((a, b) => compareHits(BY_TITLE, a.node, b.node))
        .map((hit) => ({ drive, node: hit.node, hit, topic: hit.tagged ? id : undefined })),
    );
    const homes = await this.homesOf(all.filter(({ hit }) => hit.tagged));
    for (const one of all.sort((a, b) => rank(a.node) - rank(b.node))) {
      const keys = one.hit.tagged ? (homes.get(one.node) ?? []) : keysOf(one.node);
      // A folder joins those of other drives, never one of its own drive.
      const fits = ({ drive, node }: Member) => drive !== one.drive && !apart(node, one.node);
      const stone = keys
        .map((key) => known.get(key))
        .find((stone) => stone?.members.every(fits)) ?? { members: [] };
      stone.members.push(one);
      stoneOf.set(one.hit, stone);
      for (const key of keys) if (!known.has(key)) known.set(key, stone);
    }
    let order: { members: Member[] }[] = [];
    for (const { drive, hits } of lists) {
      if (hidden.includes(driveKey(drive))) continue;
      order = weave(
        order,
        hits.flatMap((hit) => stoneOf.get(hit) ?? []),
      );
    }
    const at = (member: Member) => this.drives.indexOf(member.drive);
    const stones = order.map(({ members }) => this.groupOf(members.sort((a, b) => at(a) - at(b))));
    if (group.root) this.top = new Set(stones);
    for (const stone of stones) {
      for (const { drive, node, topic } of stone.members) {
        const id = this.idOf(drive, node.id);
        if (topic === undefined) this.groups.set(id, stone);
        else this.loose.set(`${topic} ${id}`, stone);
      }
    }
    return stones;
  }

  /**
   * What each of `tagged` is known by: the stone it is where it lies, which is read only when several
   * drives have one alike. Any other stands alone, as does one whose place cannot be read.
   */
  private async homesOf(tagged: readonly Member[]): Promise<Map<GraphRiverNodeVm, string[]>> {
    /** The drive that has a folder like it; `null` when several do. */
    const like = new Map<string, DomainVm | null>();
    for (const { drive, node } of tagged) {
      for (const key of keysOf(node)) {
        const held = like.get(key);
        like.set(key, held === undefined || held === drive ? drive : null);
      }
    }
    const out = new Map<GraphRiverNodeVm, string[]>();
    await Promise.all(
      tagged.map(async ({ drive, node }) => {
        if (!keysOf(node).some((key) => like.get(key) === null)) return;
        try {
          const path = await this.keep(this.of(drive).paths, node.id, async () => {
            const ask = { focus: node.id, budget: 1, minPriority: "low" as const };
            return (await this.read(drive, ask)).path;
          });
          const at = await this.locate(drive, path, new Set());
          out.set(node, [`\n@${at[at.length - 1].id}`]);
        } catch (error: unknown) {
          logPart(error);
        }
      }),
    );
    return out;
  }

  /** The stone node `id` of `drive` is, as far as its folder was listed; else the node alone. */
  private idAt(drive: DomainVm, id: string): string {
    const own = this.idOf(drive, id);
    const top = this.trunks.get(driveKey(drive));
    if (top !== undefined && (top.root.id === id || top.folder?.id === id)) {
      return this.rootGroup?.id ?? own;
    }
    return this.groups.get(own)?.id ?? own;
  }

  /** The stone node `id` of `drive` is under `topic`, which only tags it. */
  private looseId(drive: DomainVm, topic: string, id: string): string {
    const own = this.idOf(drive, id);
    return this.loose.get(`${this.idOf(drive, topic)} ${own}`)?.id ?? own;
  }

  /** The node a stone shows. */
  private nodeOf(group: Group, hidden: readonly string[] = []): GraphRiverNodeVm {
    const seen = group.members.filter(({ drive }) => !hidden.includes(driveKey(drive)));
    const first = (seen[0] ?? group.members[0]).node;
    if (group.members.length === 1) return { ...first, id: group.id };
    if (group.root) {
      return {
        id: group.id,
        kind: "Collection",
        title: ALL_DRIVES,
        link: first.link,
        priority: "normal",
      };
    }
    const members = (seen.length === 0 ? group.members : seen).map(({ node }) => node);
    // One priority: the lowest, with its band.
    const lead = members.reduce((best, node) => (numberOf(node) < numberOf(best) ? node : best));
    // One last-updated time: the most recent across the visible drives (D-126).
    const updated = members.reduce<number | undefined>(
      (best, { updated_ms }) =>
        updated_ms == null ? best : best == null || updated_ms > best ? updated_ms : best,
      undefined,
    );
    return {
      ...first,
      id: group.id,
      priority: lead.priority,
      priority_number: lead.priority_number,
      module: members.find(({ module }) => module != null)?.module ?? null,
      tag: members.find(({ tag }) => tag != null)?.tag ?? null,
      // The first drive's word, but a folder in any of them is more than the graph alone (D-109).
      stands_for:
        first.stands_for === "graph" && members.some((node) => node.stands_for === "folder")
          ? "folder"
          : first.stands_for,
      ...(updated === undefined ? {} : { updated_ms: updated }),
    };
  }

  /** `node` of `drive` with this atlas's id. */
  private adopt(drive: DomainVm, node: GraphRiverNodeVm): GraphRiverNodeVm {
    return { ...node, id: this.idAt(drive, node.id) };
  }

  private rowsOf(drive: DomainVm, rows: readonly GraphRiverRowVm[]): GraphRiverRowVm[] {
    return rows.map((row) => ({ ...row, node: this.adopt(drive, row.node) }));
  }

  /** `path`, one `drive` answered, without the drive's own folder, as far as its top was read. */
  private shorten(drive: DomainVm, path: readonly GraphRiverNodeVm[]): GraphRiverNodeVm[] {
    const folder = this.trunks.get(driveKey(drive))?.folder;
    return folder != null && path[1]?.id === folder.id ? [path[0], ...path.slice(2)] : [...path];
  }

  /** A path `drive` answered, as the map's: this atlas's ids, and no folder of the drive's own. */
  pathOf(drive: DomainVm, path: readonly GraphRiverNodeVm[]): GraphRiverNodeVm[] {
    return this.shorten(drive, path).map((node) => this.adopt(drive, node));
  }

  /** The stones from the root to the end of `path`, a path `drive` answered. */
  private async locate(
    drive: DomainVm,
    path: readonly GraphRiverNodeVm[],
    failed: Set<string>,
  ): Promise<Group[]> {
    // Only a drive's top says which of two such folders is its own.
    if (path.length > 1 && isDriveFolder(path[0], path[1])) await this.trunkOf(drive);
    const [top, ...below] = this.shorten(drive, path);
    if (top === undefined) return [];
    if (!this.several) {
      this.rootGroup = this.groupOf([{ drive, node: top }], true);
      return [this.rootGroup, ...below.map((node) => this.groupOf([{ drive, node }]))];
    }
    const root = await this.root();
    const mine = root.members.find((member) => driveKey(member.drive) === driveKey(drive));
    // Not under the drive's root: nothing says what stands beside it in another drive.
    if (mine?.node.id !== top.id) {
      return [top, ...below].map((node) => this.groupOf([{ drive, node }]));
    }
    const out = [root];
    for (const node of below) {
      const parent = out[out.length - 1];
      const alone = this.groupOf([{ drive, node }]);
      if (parent.members.length === 1) {
        out.push(alone);
        continue;
      }
      const beside = await this.under(parent, failed, undefined, [], true);
      const at = beside.find((group) =>
        group.members.some((m) => m.node.id === node.id && driveKey(m.drive) === driveKey(drive)),
      );
      out.push(at ?? alone);
    }
    return out;
  }

  /** Each drive's part of `group`. */
  private partsOf(
    group: Group,
    ask: Pick<Asking, "failed" | "hidden" | "minPriority">,
    sort?: string,
  ): Promise<StonePart[]> {
    return each(this.feetOf(group, ask.hidden), ask.failed, async (foot) => ({
      drive: foot.drive,
      stone: await this.stoneOf(foot.drive, foot.id, ask.minPriority, sort),
    }));
  }

  /** `group` as one stone of the frame: its drives' stones, `read` of them, added up. */
  private async stone(
    group: Group,
    role: GraphRiverStoneVm["role"],
    bank: string | null,
    ask: Pick<Asking, "failed" | "hidden" | "minPriority">,
    read = this.partsOf(group, ask),
  ): Promise<GraphRiverStoneVm> {
    let parts = await read;
    const [first] = parts;
    const node = this.nodeOf(group, ask.hidden);
    const tagged = group.members.every(({ topic }) => topic !== undefined);
    // As its title: the first drive's that has one. "All drives" is no node.
    const sentence = isEvery(group)
      ? undefined
      : parts.find(({ stone }) => stone.sentence != null)?.stone.sentence;
    if (parts.length === 1) {
      const rows = this.rowsOf(first.drive, first.stone.rows);
      return { ...first.stone, node, role, bank, tagged, sentence, rows };
    }
    const view: GraphStoneViewVm = group.root
      ? { mode: "names", rows: 2, sort: BY_UPDATED, sort_chosen: false, stored: false }
      : { ...first.stone.view };
    // Every drive's rows must share the stone's sort before they merge across drives.
    if (parts.some(({ stone }) => stone.view.sort !== view.sort)) {
      parts = await this.partsOf(group, ask, view.sort);
    }
    const under = await this.seen(group, view, ask);
    const entries = parts.reduce((sum, { stone }) => sum + stone.entries, 0);
    const files = parts.flatMap(({ drive, stone }) =>
      this.rowsOf(drive, stone.rows).filter((row) => row.node.kind !== "Collection"),
    );
    const folders = under.map(({ node }) => ({ node, incoming: 0, selected: false }));
    const listed = (view.mode === "names" ? [...folders, ...files] : files).sort((a, b) =>
      compareIn(view.sort, a.node, b.node),
    );
    const rows = view.mode === "title" ? [] : listed.slice(0, view.rows);
    const total = view.mode === "title" ? 0 : entries + (view.mode === "names" ? under.length : 0);
    return {
      node,
      role,
      bank,
      tagged,
      sentence,
      view,
      collections: under.length,
      entries,
      rows,
      hidden_nodes: Math.max(0, total - rows.length),
      below_priority: parts.reduce((sum, { stone }) => sum + stone.below_priority, 0),
      hidden_edges: parts.reduce((sum, { stone }) => sum + stone.hidden_edges, 0),
      unfolded: false,
    };
  }

  /**
   * The stones under `group` that a drive not in `hidden` holds, each with the node it shows, by
   * priority and then as `view` says; what no sort can compare across drives stays as it was woven.
   */
  private async seen(
    group: Group,
    view: Sorted,
    { failed, hidden }: Pick<Asking, "failed" | "hidden">,
  ): Promise<{ group: Group; node: GraphRiverNodeVm }[]> {
    return (await this.under(group, failed, asked(view), hidden))
      .map((one) => ({ group: one, node: this.nodeOf(one, hidden) }))
      .sort((a, b) => compareIn(view.sort, a.node, b.node));
  }

  private revisions(): Record<string, string> {
    const out: Record<string, string> = {};
    for (const [key, { revision }] of this.known) if (revision !== null) out[key] = revision;
    return out;
  }

  // ── The map ──────────────────────────────────────────────────────────────────────────────

  /** One frame of the map. */
  async river(ask: AtlasAsk): Promise<AtlasFrame> {
    // A drive that moves while its parts are read is read again on its watch's tick: the frame
    // says the revision it began at.
    const before = this.revisions();
    const failed = new Set<string>();
    const frame = await this.frame({ ...ask, failed });
    this.path = frame.path;
    for (const drive of this.drives) if (this.unreadable(drive)) failed.add(drive.domain);
    return {
      ...frame,
      revisions: { ...this.revisions(), ...before },
      failed: [...failed],
    };
  }

  private async frame(ask: Asking): Promise<Drawn> {
    const asked = ask.focus === null ? [] : this.placesOf(ask.focus);
    const seen = asked.filter(({ drive }) => !ask.hidden.includes(driveKey(drive)));
    const [at] = seen;
    const page = { page: ask.page, pageSize: ask.pageSize, minPriority: ask.minPriority };
    const look = (drive: DomainVm, focus: string | null) =>
      this.read(drive, { ...page, focus, selected: this.selectedIn(drive, ask) });

    if (
      this.several &&
      (at === undefined || this.trunks.get(driveKey(at.drive))?.root.id === at.id)
    )
      return this.across([await this.root()], ask);

    const drive = at?.drive ?? this.drives[0];
    let lead = await look(drive, at?.id ?? null).catch((error: unknown) => {
      // A merged stone stands while any drive still has its folder.
      const rest = seen.slice(1).map((place) => place.id);
      if (rest.length === 0) throw error;
      return null;
    });
    if (lead === null) {
      const rest = seen.slice(1).map((place) => this.idOf(place.drive, place.id));
      return this.frame({ ...ask, focus: rest.join(JOIN) });
    }
    const path = await this.locate(drive, lead.path, ask.failed);
    const focus = path[path.length - 1];
    if (focus === undefined) return { ...lead, overviews: [] };
    if (focus.root) {
      const trunk = this.several ? await this.trunkOf(drive) : await this.topOf(drive, lead);
      if (trunk.rest) return this.across(path, ask);
      if (trunk.folder !== null && lead.focus === trunk.root.id) {
        lead = await look(drive, trunk.folder.id);
      }
    }
    return focus.members.length === 1
      ? this.within(drive, lead, path, ask)
      : this.across(path, ask);
  }

  /** The only drive's top; a frame of its graph root says it without another read. */
  private topOf(drive: DomainVm, frame: GraphRiverOutput): Promise<Trunk> {
    return frame.path.length === 1 ? this.trunkFrom(drive, frame) : this.trunkOf(drive);
  }

  /** The selected row's own id, when it is in `drive`. */
  private selectedIn(drive: DomainVm, ask: AtlasAsk): string | null {
    if (ask.selected === null) return null;
    const place = this.placesOf(ask.selected).find(
      (one) => driveKey(one.drive) === driveKey(drive),
    );
    return place?.id ?? null;
  }

  /** `frame`, one drive's, with this atlas's ids and `path` in place of its own. */
  private async within(
    drive: DomainVm,
    frame: GraphRiverOutput,
    path: readonly Group[],
    ask: Asking,
  ): Promise<Drawn> {
    const focus = path[path.length - 1];
    const parent = path[path.length - 2] ?? null;
    const tagged = new Set(frame.stones.flatMap((one) => (one.tagged ? one.node.id : [])));
    const id = (own: string) =>
      own === frame.focus
        ? focus.id
        : own === frame.parent && parent !== null
          ? parent.id
          : tagged.has(own)
            ? this.looseId(drive, frame.focus, own)
            : this.idAt(drive, own);
    const node = (own: GraphRiverNodeVm) => ({ ...own, id: id(own.id) });
    const stones = await Promise.all(
      frame.stones
        .filter((stone) => stone.role !== "parent" || parent !== null)
        .map(async (stone): Promise<GraphRiverStoneVm> => {
          if (
            stone.role === "parent" &&
            parent !== null &&
            // Its drive's answer is not all of it: other drives have it too, or it is the root
            // seen from the drive's own folder.
            (parent.members.length > 1 || (parent.root && frame.path.length > path.length))
          )
            return this.stone(parent, "parent", null, ask);
          return {
            ...stone,
            node: stone.role === "current" ? this.nodeOf(focus) : node(stone.node),
            bank: stone.bank == null ? stone.bank : id(stone.bank),
            rows: stone.rows.map((row) => ({ ...row, node: node(row.node) })),
          };
        }),
    );
    const said = frame.stones.find(({ role }) => role === "current")?.overview;
    return {
      ...frame,
      overviews: said == null ? [] : [{ drive, said }],
      path: path.map((group) => this.nodeOf(group, ask.hidden)),
      focus: focus.id,
      parent: parent?.id ?? null,
      selected: frame.selected == null ? frame.selected : node(frame.selected),
      stones,
      banks: frame.banks.map((bank) => ({
        ...bank,
        owner: id(bank.owner),
        stones: bank.stones.map(id),
      })),
      edges: frame.edges
        .filter((edge) => parent !== null || edge.from_stone !== frame.parent)
        .map((edge) => ({
          ...edge,
          from: id(edge.from),
          to: id(edge.to),
          from_stone: id(edge.from_stone),
          to_stone: id(edge.to_stone),
        })),
    };
  }

  /** A frame whose current stone is in several drives. */
  private async across(path: readonly Group[], ask: Asking): Promise<Drawn> {
    const focus = path[path.length - 1];
    const parent = path[path.length - 2] ?? null;
    const parts = this.partsOf(focus, ask);
    const [current, above] = await Promise.all([
      this.stone(focus, "current", null, ask, parts),
      parent === null ? null : this.stone(parent, "parent", null, ask),
    ]);
    const all = await this.seen(focus, current.view, ask);
    const shown = all.filter(({ node }) => RANK[node.priority] >= RANK[ask.minPriority]);
    const first = ask.page * ask.pageSize;
    const drawn = shown.slice(first, first + ask.pageSize);
    const children = await Promise.all(
      drawn.map(({ group }) => this.stone(group, "child", focus.id, ask)),
    );
    const below = all.length - shown.length;
    const bank: GraphRiverBankVm = {
      owner: focus.id,
      stones: drawn.map(({ node }) => node.id),
      total: all.length,
      first,
      hidden_nodes: all.length - drawn.length,
      below_priority: below,
      hidden_edges: 0,
    };
    const stones = [current, ...(above === null ? [] : [above]), ...children];
    const links = await this.links(focus, stones, ask);
    return {
      overviews: isEvery(focus)
        ? []
        : (await parts).flatMap(({ drive, stone: { overview: said } }) =>
            said == null ? [] : [{ drive, said }],
          ),
      ok: true,
      domain: focus.members[0].drive.domain,
      revision: focus.members
        .map(({ drive }) => `${driveKey(drive)} ${this.of(drive).revision ?? ""}`)
        .join(JOIN),
      layout: "journey",
      budget: JOURNEY_BUDGET,
      page: ask.page,
      min_priority: ask.minPriority,
      path: path.map((group) => this.nodeOf(group, ask.hidden)),
      focus: focus.id,
      parent: parent?.id ?? null,
      selected: links.selected,
      stones: links.stones,
      banks: [bank],
      edges: [
        ...(parent === null ? [] : [containsEdge(parent.id, focus.id)]),
        ...children
          .filter(({ tagged }) => !tagged)
          .map(({ node }) => containsEdge(focus.id, node.id)),
        ...links.edges,
      ],
      hidden_nodes: bank.hidden_nodes,
      hidden_edges: 0,
      below_priority: below,
    };
  }

  /**
   * The selected row's incoming links, read in its own drive: each source is a row of a stone
   * already drawn, else of a source stone.
   */
  private async links(
    focus: Group,
    stones: readonly GraphRiverStoneVm[],
    ask: AtlasAsk,
  ): Promise<{
    selected: GraphRiverNodeVm | null;
    stones: GraphRiverStoneVm[];
    edges: GraphRiverEdgeVm[];
  }> {
    const none = { selected: null, stones: [...stones], edges: [] };
    const place = ask.selected === null ? undefined : this.placesOf(ask.selected)[0];
    if (place === undefined) return none;
    const { drive } = place;
    // The root reads one drive from two collections: the one holding the row draws its links.
    let frame: GraphRiverOutput | null = null;
    for (const foot of this.feetOf(focus)) {
      if (driveKey(foot.drive) !== driveKey(drive)) continue;
      frame = await this.read(drive, {
        focus: foot.id,
        selected: place.id,
        minPriority: ask.minPriority,
      });
      if (frame.edges.some((edge) => edge.relation === LINKS_TO)) break;
    }
    if (frame === null) return none;
    const held = frame.focus;
    const id = (own: string) => (own === held ? focus.id : this.idAt(drive, own));
    const out = [...stones];
    const edges: GraphRiverEdgeVm[] = [];
    let sources = 0;
    for (const edge of frame.edges) {
      if (edge.relation !== LINKS_TO || edge.to !== place.id) continue;
      // Drawn already, it may be there as what a topic tags.
      const own = this.idOf(drive, edge.from_stone);
      const drawn = out.find(({ node }) => node.id.split(JOIN).includes(own));
      const from = drawn?.node.id ?? id(edge.from_stone);
      const source = frame.stones.find((stone) => stone.node.id === edge.from_stone);
      const row = source?.rows.find((one) => one.node.id === edge.from);
      const at = out.findIndex((stone) => stone.node.id === from);
      if (at >= 0) {
        const there = out[at];
        if (row !== undefined && !there.rows.some((one) => one.node.id === id(edge.from))) {
          out[at] = { ...there, rows: [...there.rows, ...this.rowsOf(drive, [row])] };
        }
      } else if (source !== undefined && row !== undefined && sources < MOST_SOURCES) {
        sources += 1;
        out.push({
          ...source,
          node: { ...source.node, id: from },
          role: "source",
          bank: null,
          rows: this.rowsOf(drive, [row]),
        });
      } else continue;
      edges.push({
        ...edge,
        from: id(edge.from),
        to: id(edge.to),
        from_stone: from,
        to_stone: id(edge.to_stone),
      });
    }
    const selected = frame.selected == null ? null : this.adopt(drive, frame.selected);
    return { selected, stones: out, edges };
  }

  // ── Search and entries ───────────────────────────────────────────────────────────────────

  private hitsOf(drive: DomainVm, output: GraphFindOutput): FinderHit[] {
    return output.groups.flatMap((group) => {
      const place = this.placeOf(drive, group.path, group.collection ?? null);
      return lying(group).map((hit) => ({
        node: hit.tagged
          ? { ...hit.node, id: this.looseId(drive, group.collection?.id ?? "", hit.node.id) }
          : this.adopt(drive, hit.node),
        incoming: hit.incoming,
        variants: hit.variants,
        fileExtension: hit.file_extension,
        module: hit.module && { drive, node: hit.module },
        tagged: hit.tagged,
        ...place,
      }));
    });
  }

  /** A collection of `drive` and the path to it, as the map's. */
  private placeOf(
    drive: DomainVm,
    above: readonly GraphRiverNodeVm[],
    holder: GraphRiverNodeVm | null,
  ): Pick<FinderHit, "collection" | "path"> {
    const path = this.pathOf(drive, above);
    const root = this.rootGroup;
    if (root !== null && root.members.length > 1 && path[0]?.id === root.id) {
      path[0] = this.nodeOf(root);
    }
    const collection =
      holder === null
        ? null
        : (path.find((node) => node.id === this.idAt(drive, holder.id)) ??
          this.adopt(drive, holder));
    return { collection, path };
  }

  private placed(drive: DomainVm, one: GraphPlacedNodeVm): FinderHit {
    return {
      node: this.adopt(drive, one.node),
      incoming: one.incoming,
      fileExtension: one.file_extension,
      ...this.placeOf(drive, one.path, one.collection ?? null),
    };
  }

  /** Read only the focused row, without walking there or changing this atlas's path. */
  async preview(node: GraphRiverNodeVm, hidden: readonly string[], known?: GraphRiverStoneVm) {
    const { id } = node;
    const at = this.placesOf(id).find(({ drive }) => !hidden.includes(driveKey(drive)));
    if (!at) return null;
    const { drive } = at;
    if (node.kind !== "Collection") {
      const file = await this.client.call("graph.view_node", {
        node: at.id,
        target: { domain: drive.domain, server: drive.server },
      });
      return { file, sentence: file.sentence, names: [], count: null };
    }
    const group = this.stones.get(id);
    const stone =
      known ??
      (await (group
        ? this.stone(group, "child", null, { hidden, minPriority: "low", failed: new Set() })
        : this.stoneOf(drive, at.id, "low")));
    const count = stone.entries + stone.collections;
    const names = stone.rows.slice(0, 3).map(({ node }) => node.title);
    // Title-only stones carry no example rows. Ask for just three, respecting drive
    // visibility and the merge order of folders held by more than one drive.
    if (!stone.sentence && !names.length && count > 0) {
      const rows = group
        ? (await this.search({ collection: id, direct: true, hidden, limit: 3 })).hits
        : (await this.find(drive, { collection: at.id, direct: true, limit: 3 })).groups.flatMap(
            lying,
          );
      names.push(...rows.slice(0, 3).map(({ node }) => node.title));
    }
    return { sentence: stone.sentence, names, count };
  }

  /** One page of a search, or of a stone's members, over the drives not in `hidden`. */
  async search(question: AtlasQuestion): Promise<AtlasAnswer> {
    const { hidden = [], collection, ...input } = question;
    // What stands beside a hit in another drive: read again when a drive moved since.
    await this.readTop();
    const drives = this.drives.filter((drive) => !hidden.includes(driveKey(drive)));
    let feet: Foot[] | null = null;
    let group: Group | null = null;
    if (collection != null) {
      if (this.several && this.isRoot(collection)) group = await this.root();
      else group = this.stones.get(collection) ?? null;
      if (group === null) return NOTHING;
      // Everything under the root is everything in its drives, from their graphs' own roots.
      feet = this.feetOf(input.direct === false ? { ...group, root: false } : group, hidden);
    }
    const asks: Part[] =
      feet === null
        ? drives
            .filter((drive) => !this.absent.has(driveKey(drive)))
            .map((drive) => ({ drive, input }))
        : feet.map(({ drive, id, except }) => ({
            drive,
            except,
            input: { ...input, collection: id },
          }));
    if (asks.length === 0) return NOTHING;
    if (group !== null && !group.root && group.members.length > 1) {
      await this.under(group);
    }
    const [only] = asks;
    const wrapped = this.trunks.get(driveKey(only.drive))?.folder != null;
    const listing = group !== null && input.direct === true && !narrowed(input);
    // One drive's answer is the whole of it, in its own order.
    if (asks.length === 1 && (listing || (!this.several && !wrapped))) {
      const output = await this.find(only.drive, only.input);
      return {
        hits: this.hitsOf(only.drive, output),
        count: output.count,
        next: output.next ?? null,
        failed: [],
      };
    }
    let view: Sorted = { sort: input.sort ?? BY_UPDATED, sort_chosen: true };
    if (group === null || !listing) {
      const found = await this.mixed(asks, input, view);
      // Found by its words, a folder keeps the title it was found by; else it is the map's.
      if (input.text == null) {
        for (const hit of found.hits) {
          const stone = this.stones.get(hit.node.id);
          if (stone) hit.node = this.nodeOf(stone, hidden);
        }
      }
      return found;
    }
    // All that a stone of several drives holds: its folders as the map has them, and their files.
    const failed = new Set<string>();
    const ask = { failed, hidden, minPriority: "normal" as const };
    const at = await this.stone(group, "current", null, ask);
    if (input.sort == null) view = (JSON.parse(input.after ?? "{}") as Cursor).view ?? at.view;
    const under = await this.seen(group, view, ask);
    const path = this.path[this.path.length - 1]?.id === group.id ? this.path : [at.node];
    const folders = under.map(({ group: { members }, node }) => {
      const [{ drive, hit }] = members.filter((one) => !hidden.includes(driveKey(one.drive)));
      return {
        node,
        incoming: 0,
        module: hit?.module && { drive, node: hit.module },
        tagged: hit?.tagged,
        collection: at.node,
        path,
      };
    });
    const page = await this.mixed(asks, input, view, folders);
    return {
      ...page,
      count: at.collections + at.entries,
      failed: [...new Set([...failed, ...page.failed])],
    };
  }

  /**
   * One question asked of several drives, their answers merged by priority and sort. With `folders`
   * it is all that one stone holds: those stand for the drives' own, so what is one folder on the map
   * is listed once, at its one place; and what a sort cannot compare across drives stays in each
   * drive's own order, the folders first and then drive by drive, within one priority.
   */
  private async mixed(
    asks: readonly Part[],
    input: Omit<GraphFindInput, "target">,
    view: Sorted,
    folders?: readonly FinderHit[],
  ): Promise<AtlasAnswer> {
    const { sort } = view;
    const compare = folders ? compareIn : compareHits;
    const nodes = new Map<FinderHit, GraphRiverNodeVm>();
    const node = (hit: FinderHit) => nodes.get(hit) ?? hit.node;
    const all = folders ? [{ drive: asks[0].drive, input: {}, folders }, ...asks] : asks;
    return this.merge(all, input, {
      view,
      read: async (ask, after) => {
        if (ask.folders) {
          // By its parts: a drive that failed on one page and not on the next changes a stone's id.
          const given = new Set(ask.taken.given.flatMap((id) => id.split(JOIN)));
          const hits = ask.folders
            .filter(({ node }) => !node.id.split(JOIN).some((id) => given.has(id)))
            .map((hit) => ({ own: hit.node.id, hit }));
          return { hits: () => hits, count: 0, next: null };
        }
        const output = await this.find(ask.drive, {
          ...ask.input,
          sort: asked(view),
          limit: PAGE,
          after,
        });
        const drawn = this.hitsOf(ask.drive, output);
        const laid = output.groups
          .flatMap((group) => group.hits.map((hit) => hit.node))
          .map((own, at) => {
            nodes.set(drawn[at], own);
            return { own: own.id, hit: drawn[at] };
          });
        // `find.rs` groups a page by collection: lay its hits in one order again. One has one group.
        if (!folders) laid.sort((a, b) => compare(sort, node(a.hit), node(b.hit)));
        return { hits: () => laid, count: output.count, next: output.next ?? null };
      },
      compare: (a, b) => compare(sort, node(a), node(b)),
      idOf: (hit) => hit.node.id,
      drop: (ask, hit) => folders && !ask.folders && hit.node.kind === "Collection",
    });
  }

  /**
   * One question asked of several drives, their answers laid into one list by `compare`. The cursor
   * says how far each drive was taken, by the ids given of the page it is on: whatever order a drive
   * counts its hits in, none is lost or given twice. A drive's own root and folder are no hit. One
   * that refuses a page is named on every page after it, and asked again from the start alone.
   */
  private async merge<H, I extends { collection?: string | null }>(
    asks: readonly Part<I>[],
    page: { limit?: number; after?: string | null },
    how: {
      read(ask: Part<I> & { taken: Taken }, after: string | undefined): Promise<Laid<H>>;
      compare(a: H, b: H): number;
      idOf(hit: H): string;
      view?: Sorted;
      /** Whether a drive's hit is no row of its own. */
      drop?(ask: Part<I>, hit: H): boolean | undefined;
      /** What a refusal says; without it, that the drive failed. */
      refusal?(ask: Part<I>, error: unknown): Promise<Refusal>;
      /** Leave out a drive that was not there on the first page. */
      whole?: boolean;
      /** The drives that could not even be asked: named on every page, as one that fails is. */
      unsaid?: readonly string[];
      /** Told what is found while some drives take long, of a first page alone. */
      soFar?: {
        moment: Promise<void>;
        tell(found: { hits: H[]; count: number; holding: DomainVm[]; slow: string[] }): void;
      };
      /** Waited for before the answers of all are laid. */
      ready?(): Promise<void>;
    },
  ): Promise<{
    hits: H[];
    count: number;
    next: string | null;
    failed: string[];
    away: string[];
    /** Every drive asked said the collection is not there. */
    gone: boolean;
    /** The drives that hold any hit, in the map's order. */
    holding: DomainVm[];
  }> {
    const limit = page.limit ?? PAGE;
    const cursor: Cursor =
      page.after == null
        ? { parts: {}, dropped: 0, merged: [], view: how.view, unsaid: how.unsaid }
        : (JSON.parse(page.after) as Cursor);
    const late = how.whole === true && page.after != null;
    const parts = asks.flatMap((ask) => {
      const key = partKey(ask);
      if (late && cursor.parts[key] === undefined) return [];
      const taken = cursor.parts[key] ?? { at: "", given: [], count: 0 };
      cursor.parts[key] = taken;
      return [{ ...ask, taken }];
    });
    const read = async (ask: (typeof parts)[number]) => {
      const output = await how.read(ask, ask.taken.at || undefined);
      ask.taken.count = output.count;
      return { ask, output };
    };
    const holding = (parts: readonly { drive: DomainVm; taken: Taken }[]) =>
      this.drives.filter((drive) =>
        parts.some((part) => part.drive === drive && part.taken.count > 0),
      );
    const open = parts.filter(({ taken }) => taken.at !== null);
    const asked = open.map(read);
    const { soFar } = how;
    if (soFar !== undefined && page.after == null) {
      meanwhile(asked, soFar.moment, (there, slow) => {
        // On a cursor of its own: all of it is laid from the start once the last drive is there.
        const cursor: Cursor = { parts: {}, dropped: 0, merged: [] };
        const pages = there.map(({ ask, output }) => {
          const taken = { at: "", given: [], count: output.count };
          cursor.parts[partKey(ask)] = taken;
          return { ask: { ...ask, taken }, output };
        });
        const { hits, count } = this.lay(pages, cursor, limit, how);
        if (hits.length === 0) return;
        const domains = new Set(slow.map((at) => open[at].drive.domain));
        soFar.tell({
          hits,
          count,
          holding: holding(pages.map(({ ask }) => ask)),
          slow: [...domains],
        });
      });
    }
    const settled = await Promise.allSettled(asked);
    const pages = settled.flatMap((one) => (one.status === "fulfilled" ? [one.value] : []));
    const reasons: unknown[] = [];
    for (const [at, one] of settled.entries()) {
      if (one.status === "fulfilled") continue;
      const { taken } = open[at];
      taken.at = null;
      taken.refused = (await how.refusal?.(open[at], one.reason)) ?? "failed";
      if (taken.refused === "failed") reasons.push(one.reason);
    }
    if (pages.length === 0 && reasons.length > 0) throw reasons[0];
    for (const reason of reasons) logPart(reason);
    await how.ready?.();
    const refusing = (why: Refusal) => [
      ...new Set(
        parts.filter(({ taken }) => taken.refused === why).map(({ drive }) => drive.domain),
      ),
    ];
    const { hits, count, more } = this.lay(pages, cursor, limit, how);
    return {
      hits,
      count,
      next: more ? JSON.stringify(cursor) : null,
      failed: [...new Set([...(cursor.unsaid ?? []), ...refusing("failed")])],
      away: refusing("away"),
      gone: parts.length > 0 && parts.every(({ taken }) => taken.refused === "gone"),
      holding: holding(parts),
    };
  }

  /** `answers`, one page of each drive, as one list of at most `limit`; `cursor` goes on after it. */
  private lay<H, I extends { collection?: string | null }>(
    answers: readonly { ask: Part<I> & { taken: Taken }; output: Laid<H> }[],
    cursor: Cursor,
    limit: number,
    how: {
      compare(a: H, b: H): number;
      idOf(hit: H): string;
      drop?(ask: Part<I>, hit: H): boolean | undefined;
    },
  ): { hits: H[]; count: number; more: boolean } {
    const pages = answers.map(({ ask, output }) => {
      const given = new Set(ask.taken.given);
      return { ask, output, hits: output.hits().filter(({ own }) => !given.has(own)), at: 0 };
    });
    const hits: H[] = [];
    const seen = new Set<string>(cursor.merged);
    const spent = (one: (typeof pages)[number]) => one.at >= one.hits.length;
    // A drive whose page ran out has more to say before anything after it can be placed.
    const starved = () => pages.some((one) => spent(one) && one.output.next !== null);
    while (hits.length < limit && !starved()) {
      const [next] = pages
        .filter((one) => !spent(one))
        .sort((a, b) => how.compare(a.hits[a.at].hit, b.hits[b.at].hit));
      if (next === undefined) break;
      const { own, hit } = next.hits[next.at];
      next.at += 1;
      next.ask.taken.given.push(own);
      const top = this.trunks.get(driveKey(next.ask.drive));
      if (
        how.drop?.(next.ask, hit) ||
        own === next.ask.except ||
        own === top?.root.id ||
        own === top?.folder?.id ||
        seen.has(how.idOf(hit))
      ) {
        cursor.dropped += 1;
        continue;
      }
      const id = how.idOf(hit);
      seen.add(id);
      if (id.includes(JOIN)) cursor.merged.push(id);
      hits.push(hit);
    }
    for (const one of pages) {
      if (!spent(one)) continue;
      one.ask.taken.at = one.output.next;
      one.ask.taken.given = [];
    }
    const counted = Object.values(cursor.parts).reduce((sum, part) => sum + part.count, 0);
    return {
      hits,
      count: Math.max(hits.length, counted - cursor.dropped),
      more: pages.some(({ ask }) => ask.taken.at !== null),
    };
  }

  // ── The search bar ───────────────────────────────────────────────────────────────────────

  /** The drives on the map that are on this device. */
  private readable(hidden: readonly string[]): DomainVm[] {
    return this.drives.filter(
      (drive) => !hidden.includes(driveKey(drive)) && !this.absent.has(driveKey(drive)),
    );
  }

  /**
   * What `drive` refused with `error`. The graph module says the same of a node it does not know
   * and of a drive it does not: a drive knows its own nodes when its top can be read now, which
   * what was kept of it does not say.
   */
  private async refusal(drive: DomainVm, error: unknown): Promise<Refusal> {
    if (!isGone(error)) return notHere(error) ? "away" : "failed";
    try {
      await this.read(drive, { focus: null, minPriority: "low" });
      return "gone";
    } catch (why: unknown) {
      return notHere(why) ? "away" : "failed";
    }
  }

  /**
   * Where the parts of `under` are, each asked of the drive it is said to be in, or of every drive
   * when nothing says. With `check`, one this atlas knows is asked for again: it may be gone.
   */
  private async recall(
    under: NamedUnder,
    check: boolean,
  ): Promise<{ places: Place[]; away: Set<string>; failed: Map<string, unknown> }> {
    const parts = under.id.split(JOIN);
    const out = { places: [] as Place[], away: new Set<string>(), failed: new Map() };
    const suffix = (drive: DomainVm) => `@${drive.domain}@${drive.server}`;
    const found = await Promise.all(
      parts.map(async (part, index) => {
        const held = this.places.get(part);
        const by = this.drives.find((drive) => part.endsWith(suffix(drive)));
        const said = under.drives?.length === parts.length ? under.drives[index] : undefined;
        const known = said === undefined || (held && driveKey(held.drive) === said) ? held : null;
        if (known && !check) return { place: known, refused: [] };
        const own = known?.id ?? (by === undefined ? part : part.slice(0, -suffix(by).length));
        const key = known ? driveKey(known.drive) : (said ?? (by && driveKey(by)));
        const asked =
          key === undefined ? this.drives : this.drives.filter((drive) => driveKey(drive) === key);
        if (key !== undefined && asked.length === 0) {
          return { place: null, refused: [{ key, why: "away" as Refusal, error: null }] };
        }
        const answers = await Promise.allSettled(
          asked.map((drive) =>
            this.client.call("graph.view_node", {
              target: { server: drive.server, domain: drive.domain },
              node: own,
            }),
          ),
        );
        const at = answers.findIndex(({ status }) => status === "fulfilled");
        if (at >= 0) {
          this.idOf(asked[at], own);
          return { place: { drive: asked[at], id: own }, refused: [] };
        }
        const refused = await Promise.all(
          answers.flatMap((one, at) =>
            one.status === "fulfilled"
              ? []
              : [
                  this.refusal(asked[at], one.reason).then((why) => ({
                    key: driveKey(asked[at]),
                    why,
                    error: one.reason as unknown,
                  })),
                ],
          ),
        );
        return { place: null, refused };
      }),
    );
    for (const { place, refused } of found) {
      if (place !== null) out.places.push(place);
      for (const { key, why, error } of refused) {
        if (why === "away") out.away.add(key);
        else if (why === "failed") out.failed.set(key, error);
      }
    }
    return out;
  }

  /**
   * Whether every drive stone `id` can be in says it is gone. One that is away or cannot say leaves
   * it standing: going there tells the person which it is.
   */
  async hasLost(id: string): Promise<boolean> {
    const { places, away, failed } = await this.recall({ id }, false);
    return places.length + away.size + failed.size === 0;
  }

  /** A question asked of whole drives: those it names, or every one on the map. */
  whole({ drives, hidden }: AskedWhere): Scope {
    const listed = new Set(this.drives.map(driveKey));
    const asked = this.drives.filter((drive) =>
      drives === null ? !hidden.includes(driveKey(drive)) : drives.includes(driveKey(drive)),
    );
    return {
      places: asked.map((drive) => ({ drive, collection: null })),
      away: (drives ?? []).filter((key) => !listed.has(key)).map(domainOf),
      failed: new Map(),
    };
  }

  /** Where a question goes; `null` when the collection it is narrowed to is gone. */
  async scope(where: AskedWhere, check: boolean): Promise<Scope | null> {
    const { drives, under } = where;
    if (under === null || this.isRoot(under.id)) return this.whole(where);
    const asked = (key: string) => drives === null || drives.includes(key);
    const { places, away, failed } = await this.recall(under, check);
    if (places.length + away.size + failed.size === 0) return null;
    return {
      places: places
        .filter(({ drive }) => asked(driveKey(drive)))
        .map(({ drive, id }) => ({ drive, collection: id })),
      away: [...away].filter(asked).map(domainOf),
      failed: new Map([...failed].filter(([key]) => asked(key))),
    };
  }

  /** `scope`'s drives that could not say, named beside the others; alone, they are the answer. */
  unsaid({ places, failed }: Scope): string[] {
    const reasons = [...failed.values()];
    if (places.length === 0 && reasons.length > 0) throw reasons[0];
    for (const reason of reasons) logPart(reason);
    return [...failed.keys()].map(domainOf);
  }

  /** The top of the map, where there are several drives: a thing is then known beside its like. */
  async readTop(): Promise<void> {
    if (this.several) await this.under(await this.root());
  }

  /** When what {@link readTop} reads of `drive` is there, or cannot be. */
  private async ownTop(drive: DomainVm): Promise<void> {
    // One that said before that it has none is not asked again for every question.
    if (!this.several || this.absent.has(driveKey(drive))) return;
    try {
      const { root } = await this.trunkOf(drive);
      const feet = this.feetOf({ id: root.id, members: [{ drive, node: root }], root: true });
      await Promise.all(feet.map(({ id }) => this.childrenOf(drive, id)));
    } catch (error: unknown) {
      logPart(error);
    }
  }

  /**
   * {@link readTop}, for a question asked `where`, whose answers are laid with it. While there is
   * somebody to tell what some drives found (`soFar`), a drive that is slow to say its top is slow
   * to answer, and one that is not asked is waited for a moment alone. But where only the top can
   * say what `under` is, it is waited for.
   */
  async topFor({ under }: AskedWhere, soFar: SoFar<never> | undefined): Promise<Tops> {
    const moment = later(TOGETHER_MS);
    const all = this.readTop();
    if (soFar === undefined || (under !== null && this.rootGroup === null)) {
      await all;
      return { beside: (_, answer) => answer, laid: () => all, moment };
    }
    await Promise.race([all, moment]);
    return {
      moment,
      beside: async (drive, answer) => {
        const top = this.ownTop(drive);
        try {
          return await answer;
        } finally {
          await top;
        }
      },
      laid: async (asked) => {
        if (this.drives.every((drive) => asked.includes(drive))) await all;
      },
    };
  }

  /**
   * One page of the bar's search: every asked drive's hits as one list, best first. `soFar` is told
   * what is found while some drive takes long, when that is anything.
   */
  async searchAll(question: AtlasSearch, soFar?: SoFar<AtlasFound>): Promise<AtlasFound> {
    // Where a hit stands beside its like in another drive: read again when a drive moved since.
    const tops = await this.topFor(question, soFar);
    const scope = await this.scope(question, false);
    if (scope !== null) {
      const found = await this.searchIn(question, scope, tops, soFar);
      if (!found.underGone) return found;
    }
    // Told so far, it would not say that the collection is gone.
    const everywhere = await this.searchIn(question, this.whole(question), tops);
    return { ...everywhere, underGone: true };
  }

  /** `question` asked where `scope` says, which may turn out to be gone. */
  private async searchIn(
    question: AtlasSearch,
    scope: Scope,
    tops: Tops,
    soFar?: SoFar<AtlasFound>,
  ): Promise<AtlasFound> {
    const unsaid = this.unsaid(scope);
    const { limit, after } = question;
    const input: Omit<GraphSearchInput, "target"> = {
      text: question.text,
      mode: question.mode,
      ...(question.kind === null ? {} : { kind: question.kind }),
      ...(question.priorities.length === 0 ? {} : { priorities: question.priorities }),
      ...(question.tags.length === 0 ? {} : { tags: question.tags }),
      ...((question.excludedTags?.length ?? 0) === 0
        ? {}
        : { excluded_tags: question.excludedTags }),
      ...(question.properties.length === 0 ? {} : { properties: question.properties }),
    };
    const asks = scope.places.map(
      ({ drive, collection }): Part<Omit<GraphSearchInput, "target">> => ({
        drive,
        input: collection === null ? input : { ...input, collection },
      }),
    );
    const indexes = new Map<DomainVm, GraphSearchIndexVm>();
    // The drives with more than `graph.search` counts: each says one more than its most.
    const beyond = new Set<DomainVm>();
    const rank = new Map(this.drives.map((drive, at) => [drive, at]));
    // Of a drive that is still on its way there is nothing to say yet.
    const said = (holding: DomainVm[]) => ({
      drives: holding.map((drive) => drive.domain),
      beyond: beyond.size > 0,
      index: oneIndex([...indexes.values()]),
    });
    const { holding, gone, ...found } = await this.merge(
      asks,
      { limit, after },
      {
        read: async (ask, from) => {
          const { drive } = ask;
          const output = await tops.beside(
            drive,
            this.client.call("graph.search", {
              ...ask.input,
              target: { server: drive.server, domain: drive.domain },
              limit: PAGE,
              after: from,
            }),
          );
          indexes.set(ask.drive, output.index);
          if (output.count > MOST_COUNTED) beyond.add(ask.drive);
          const laid = (hit: GraphSearchHitVm): { own: string; hit: SearchHit }[] => {
            const { score, reasons, title, passage } = hit;
            const said = { drive, score, reasons, title, passage };
            if (hit.placed != null) {
              const placed = this.placed(drive, hit.placed);
              return [
                {
                  own: hit.placed.node.id,
                  hit: { ...said, id: placed.node.id, placed, file: null },
                },
              ];
            }
            if (hit.file == null) return [];
            const id = `file ${driveKey(drive)} ${hit.file.entry}`;
            return [{ own: id, hit: { ...said, id, placed: null, file: hit.file } }];
          };
          return {
            hits: () => output.hits.flatMap(laid),
            count: Math.min(output.count, MOST_COUNTED),
            next: output.next ?? null,
          };
        },
        compare: (a, b) => b.score - a.score || (rank.get(a.drive) ?? 0) - (rank.get(b.drive) ?? 0),
        idOf: (hit) => hit.id,
        // Only a collection can be gone: of a whole drive, the same words say it is not here.
        refusal: async ({ drive, input: { collection } }, error) =>
          collection == null && isGone(error) ? "away" : this.refusal(drive, error),
        whole: true,
        unsaid,
        ready: () => tops.laid(asks.map(({ drive }) => drive)),
        soFar: soFar && {
          moment: tops.moment,
          tell: ({ holding, ...found }) =>
            soFar({
              ...found,
              ...said(holding),
              next: null,
              failed: unsaid,
              away: scope.away,
              underGone: false,
            }),
        },
      },
    );
    return {
      ...found,
      ...said(holding),
      away: [...new Set([...scope.away, ...found.away])],
      // What went between two pages is told by the tick that says so.
      underGone: gone && scope.away.length + unsaid.length === 0 && after == null,
    };
  }

  // ── What only a query asks: that part of keeper is loaded for it (`atlas-cypher.ts`) ──

  /**
   * A query run in each asked drive, their rows kept apart (no query crosses a domain). A name one
   * drive has and another has not is a mistake only there: the query is wrong when no drive ran it.
   */
  async cypherAll(ask: CypherAsk, soFar?: SoFar<CypherAnswer>): Promise<CypherAnswer> {
    return (await byQuery()).cypherAll(this, ask, soFar);
  }

  /** What is wrong with `query`, not running it, by the rule {@link cypherAll} has. */
  async checkCypher(query: string, where: AskedWhere): Promise<CypherMistake | null> {
    return (await byQuery()).checkCypher(this, query, where);
  }

  /** The names a query asked `where` can use, most used first. */
  async vocabulary(where: AskedWhere): Promise<CypherVocabulary> {
    return (await byQuery()).vocabulary(this, where);
  }

  /**
   * The properties of what is in the drives that `written` may be, whole, as a query reads a name:
   * itself where a drive has it so, else those that end so. None when no drive has one, or says; as it
   * is written where no query is answered.
   */
  async propertiesCalled(written: string, hidden: readonly string[]): Promise<string[]> {
    if (!this.queries) return [written];
    return (await byQuery()).propertiesCalled(this, written, this.readable(hidden));
  }

  /** Every tag used across the visible (or selected) drives on this device, most used first. */
  async tags(
    hidden: readonly string[] = [],
    drives: readonly string[] | null = null,
  ): Promise<TagOption[]> {
    if (!this.queries) return [];
    const asked =
      drives === null
        ? this.readable(hidden)
        : this.drives.filter(
            (drive) => drives.includes(driveKey(drive)) && !this.absent.has(driveKey(drive)),
          );
    if (asked.length === 0) return [];
    const perDrive = await Promise.allSettled(
      asked.map((drive) => {
        const key = driveKey(drive);
        const known = this.of(drive);
        if (known.tags !== null) return known.tags;
        const reading = this.client
          .call("graph.vocabulary", { target: { server: drive.server, domain: drive.domain } })
          .then(
            (output) => {
              const list = output.tags.map(({ text, count }) => ({ text, count }));
              // If `forget(drive)` invalidated this entry while in flight, do not rewind `known`.
              if (this.known.get(key) !== known) return list;
              this.noted(drive, output.revision);
              const current = this.of(drive);
              if (current.tags === null) current.tags = Promise.resolve(list);
              return list;
            },
            (error: unknown) => {
              if (known.tags === reading) known.tags = null;
              if (!notHere(error)) logPart(error);
              return [] as readonly TagOption[];
            },
          );
        known.tags = reading;
        return reading;
      }),
    );
    const merged = new Map<string, number>();
    for (const result of perDrive) {
      if (result.status !== "fulfilled") continue;
      for (const { text, count } of result.value) {
        merged.set(text, (merged.get(text) ?? 0) + count);
      }
    }
    return [...merged.entries()]
      .map(([text, count]) => ({ text, count }))
      .sort((a, b) => b.count - a.count || byText(a.text, b.text));
  }

  /** The hit a node of a query's answer is. */
  hitOf(drive: DomainVm, one: GraphPlacedNodeVm): SearchHit {
    const placed = this.placed(drive, one);
    return {
      id: placed.node.id,
      drive,
      placed,
      file: null,
      score: 0,
      reasons: [],
      title: [{ text: placed.node.title, hit: false }],
      passage: [],
    };
  }
}

/** Several drives' indexes as one: building while any is, there when any is. */
function oneIndex(all: readonly GraphSearchIndexVm[]): GraphSearchIndexVm | null {
  if (all.length === 0) return null;
  const state = (side: "words" | "meaning") =>
    all.some((one) => one[side] === "building")
      ? "building"
      : all.some((one) => one[side] === "ready")
        ? "ready"
        : "absent";
  const problems = all.flatMap(({ problem }) => problem ?? []);
  return {
    words: state("words"),
    meaning: state("meaning"),
    indexed: all.reduce((sum, one) => sum + one.indexed, 0),
    total: all.reduce((sum, one) => sum + one.total, 0),
    ...(problems.length === 0 ? {} : { problem: problems.join(" ") }),
  };
}

const NOTHING: AtlasAnswer = { hits: [], count: 0, next: null, failed: [] };

/** Whether `input` asks for less than all of a collection's members. */
function narrowed(input: Omit<GraphFindInput, "target">): boolean {
  return (
    input.text != null ||
    input.kind != null ||
    [
      input.tags,
      input.excluded_tags,
      input.priorities,
      input.incoming,
      input.outgoing,
      input.properties,
    ].some((list) => (list?.length ?? 0) > 0)
  );
}
