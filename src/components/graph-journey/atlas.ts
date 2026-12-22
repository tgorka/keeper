/**
 * Every drive this device opens, read as one map.
 *
 * The graph module answers about one domain at a time, and stays that way: no operation, row or
 * permission crosses a domain. This module asks each drive for its own part and lays the answers
 * side by side, so the River view walks one tree:
 *
 * - **one root** holds what is at the top of every drive. A drive whose graph root only wraps a
 *   folder of the drive's own name shows that folder's members there, never the folder;
 * - **folders of one name** at one place in several drives are one stone ({@link Group}). A file
 *   is never merged, and a drive's second folder of a name stays a stone of its own;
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
  GraphFindInput,
  GraphFindOutput,
  GraphRiverBankVm,
  GraphRiverEdgeVm,
  GraphRiverNodeVm,
  GraphRiverOutput,
  GraphRiverPriority,
  GraphRiverRowVm,
  GraphRiverStoneVm,
} from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import { LINKS_TO } from "./river-edges";

/** The root's name when it holds several drives. */
export const ALL_DRIVES = "All drives";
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
/** Between the ids of a merged stone; no node id holds it. */
const JOIN = "+";

const RANK: Record<GraphRiverPriority, number> = { high: 2, normal: 1, low: 0 };

/** One drive among the listed ones. */
export const driveKey = (drive: DomainVm): string => `${drive.server} ${drive.domain}`;

/** Two folders are one when these are equal: case and spacing aside, the same name. */
export const nameKey = (title: string): string =>
  title.normalize("NFC").trim().replace(/\s+/g, " ").toLowerCase();

/**
 * Whether `node`, at the top of a drive's graph, is the drive's own folder: it has the root's name,
 * or that name and a remark in brackets ("makidrive (dysk)").
 */
export function isDriveFolder(root: GraphRiverNodeVm, node: GraphRiverNodeVm): boolean {
  if (node.kind !== "Collection") return false;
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
}

/** One stone: a collection of one drive, or folders of one name in several. */
interface Group {
  id: string;
  /** In the drives' order; never two of one drive. */
  members: Member[];
  root: boolean;
}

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
  children: Map<string, Promise<GraphRiverNodeVm[]>>;
  stones: Map<string, Promise<GraphRiverStoneVm>>;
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

/** A frame of the map: `graph.river`'s, with this atlas's ids. */
export interface AtlasFrame extends GraphRiverOutput {
  /** The revision each drive was read at, by {@link driveKey}. */
  revisions: Readonly<Record<string, string>>;
  /** The drives whose part of this frame could not be read; one not on this device is no failure. */
  failed: readonly string[];
}

/** One hit with where it sits: its collection and the path from the root to it. */
export interface FinderHit {
  node: GraphRiverNodeVm;
  incoming: number;
  fileExtension?: string | null;
  collection: GraphRiverNodeVm | null;
  path: GraphRiverNodeVm[];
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

/** One drive's part of a question. */
interface Part {
  drive: DomainVm;
  except?: string;
  input: Omit<GraphFindInput, "target">;
}

/** How far one drive's answers were taken: the page read next, and what of it was given already. */
interface Taken {
  /** `null` once everything was given. */
  at: number | null;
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
}

/** Where a stone's list stands: the drive listed, how far, and the drives passed over. */
interface ListCursor {
  at: number;
  after: number;
  failed: string[];
}

const partKey = ({ drive, input }: Part): string => `${driveKey(drive)} ${input.collection ?? ""}`;

/** An ask, and the drives that failed it so far. */
interface Asking extends AtlasAsk {
  failed: Set<string>;
}

const logPart = logFailure("journey.atlas");

/** Why a drive's graph is not on this device, as the Core API answers it. */
export function notHere(error: unknown): boolean {
  return (
    isCoreError(error) &&
    (error.reason === "graph_unavailable" || error.reason === "unknown_domain")
  );
}

/**
 * `make` for each of `items`, one drive's: the answers there are, in order. A drive that fails is
 * logged and named in `failed`; when all of them fail, so does this.
 */
async function each<I extends { drive: DomainVm }, T>(
  items: readonly I[],
  failed: Set<string>,
  make: (item: I) => Promise<T>,
): Promise<T[]> {
  const settled = await Promise.allSettled(items.map(make));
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

const bandOf = (members: readonly Member[]): GraphRiverPriority =>
  members.reduce<GraphRiverPriority>(
    (best, { node }) => (RANK[node.priority] > RANK[best] ? node.priority : best),
    "low",
  );

const byText = (a: string, b: string): number => (a < b ? -1 : a > b ? 1 : 0);

/** How two nodes of different drives stand under `sort`, within one band; 0 when it cannot say. */
function compareBy(sort: string, a: GraphRiverNodeVm, b: GraphRiverNodeVm): number {
  if (sort === "title") return byText(a.title, b.title);
  if (sort !== "date") return 0;
  const [x, y] = [a.date ?? "", b.date ?? ""];
  if (x === "" || y === "") return x === y ? byText(a.title, b.title) : x === "" ? 1 : -1;
  return byText(y, x) || byText(a.title, b.title);
}

/** Two hits of one question: by band, then `sort`, then id, as a drive orders its own. */
const compareIn = (sort: string, a: GraphRiverNodeVm, b: GraphRiverNodeVm): number =>
  RANK[b.priority] - RANK[a.priority] || compareBy(sort, a, b) || byText(a.id, b.id);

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
  /** Each drive's top, once read. */
  private readonly trunks = new Map<string, Trunk>();
  /** Every stone given an id, by it. */
  private readonly stones = new Map<string, Group>();
  private rootGroup: Group | null = null;
  /** The drives whose graph could not be read, and why: not asked again until forgotten. */
  private readonly absent = new Map<string, unknown>();
  /** The last frame's path, from the root to its current stone. */
  private path: GraphRiverNodeVm[] = [];

  constructor(
    private readonly client: Pick<CoreClient, "call">,
    readonly drives: readonly DomainVm[],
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
    const under = await this.under(await this.root(), "order", new Set());
    const at = under.find((group) => nameKey(group.members[0].node.title) === nameKey(name));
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

  /** Drop what was read of `drive`, or of every drive. */
  forget(drive?: DomainVm): void {
    if (drive === undefined) {
      this.known.clear();
      this.absent.clear();
    } else {
      this.known.delete(driveKey(drive));
      this.absent.delete(driveKey(drive));
    }
    this.groups = new Map();
  }

  // ── What one drive answers ───────────────────────────────────────────────────────────────

  private of(drive: DomainVm): Known {
    const key = driveKey(drive);
    let known = this.known.get(key);
    if (known === undefined) {
      known = { revision: null, trunk: null, children: new Map(), stones: new Map() };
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
    },
  ): Promise<GraphRiverOutput> {
    const frame = await this.client.call("graph.river", {
      target: { server: drive.server, domain: drive.domain },
      focus: ask.focus,
      layout: "journey",
      min_priority: ask.minPriority,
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

  /** The member collections of `id`, in `sort`'s order. */
  private childrenOf(drive: DomainVm, id: string, sort: string): Promise<GraphRiverNodeVm[]> {
    return this.keep(this.of(drive).children, `${sort} ${id}`, async () => {
      const out: GraphRiverNodeVm[] = [];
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
        out.push(...page.groups.flatMap((group) => group.hits.map((hit) => hit.node)));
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
  ): Promise<GraphRiverStoneVm> {
    return this.keep(this.of(drive).stones, `${minPriority} ${id}`, async () => {
      const frame = await this.read(drive, { focus: id, budget: 1, minPriority });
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
        ? await this.childrenOf(drive, root.id, "order")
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

  /** The stones under `group`: its drives' collections, those of one name as one. */
  private async under(group: Group, sort: string, failed: Set<string>): Promise<Group[]> {
    const lists = await each(this.feetOf(group), failed, async (foot) => {
      const nodes = await this.childrenOf(foot.drive, foot.id, sort);
      return { drive: foot.drive, nodes: nodes.filter((node) => node.id !== foot.except) };
    });
    const named = new Map<string, { members: Member[] }>();
    let order: { members: Member[] }[] = [];
    for (const { drive, nodes } of lists) {
      const mine = nodes.map((node) => {
        const name = nameKey(node.title);
        const known = named.get(name);
        // A folder joins those of its name in other drives, never one of its own drive.
        if (known === undefined || known.members.some((m) => driveKey(m.drive) === driveKey(drive)))
          return { name, stone: { members: [{ drive, node }] } };
        known.members.push({ drive, node });
        return { name, stone: known };
      });
      for (const { name, stone } of mine) if (!named.has(name)) named.set(name, stone);
      order = weave(
        order,
        mine.map(({ stone }) => stone),
      );
    }
    const stones = order.map(({ members }) => this.groupOf(members));
    for (const stone of stones) {
      for (const { drive, node } of stone.members) {
        this.groups.set(this.idOf(drive, node.id), stone);
      }
    }
    // The drives' own orders are woven above; what a sort can compare across drives, it orders.
    return stones
      .map((stone, index) => ({ stone, index }))
      .sort(
        (a, b) =>
          RANK[bandOf(b.stone.members)] - RANK[bandOf(a.stone.members)] ||
          (lists.length > 1
            ? compareBy(sort, a.stone.members[0].node, b.stone.members[0].node)
            : 0) ||
          a.index - b.index,
      )
      .map(({ stone }) => stone);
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
        importance: null,
        date: null,
      };
    }
    return { ...first, id: group.id, priority: bandOf(seen.length === 0 ? group.members : seen) };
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
      const beside = await this.under(parent, "order", failed);
      const at = beside.find((group) =>
        group.members.some((m) => m.node.id === node.id && driveKey(m.drive) === driveKey(drive)),
      );
      out.push(at ?? alone);
    }
    return out;
  }

  /** `group` as one stone of the frame: its drives' stones added up. */
  private async stone(
    group: Group,
    role: GraphRiverStoneVm["role"],
    bank: string | null,
    ask: Asking,
  ): Promise<GraphRiverStoneVm> {
    const parts = await each(this.feetOf(group, ask.hidden), ask.failed, async (foot) => ({
      drive: foot.drive,
      stone: await this.stoneOf(foot.drive, foot.id, ask.minPriority),
    }));
    const [first] = parts;
    const node = this.nodeOf(group, ask.hidden);
    if (parts.length === 1) {
      const rows = this.rowsOf(first.drive, first.stone.rows);
      return { ...first.stone, node, role, bank, rows };
    }
    const view = group.root
      ? { mode: "names" as const, rows: 2, sort: "order", stored: false }
      : first.stone.view;
    const under = this.seen(await this.under(group, view.sort, ask.failed), ask.hidden);
    const entries = parts.reduce((sum, { stone }) => sum + stone.entries, 0);
    const files = parts.flatMap(({ drive, stone }) =>
      this.rowsOf(drive, stone.rows).filter((row) => row.node.kind !== "Collection"),
    );
    const folders = under.map((one) => ({
      node: this.nodeOf(one, ask.hidden),
      incoming: 0,
      selected: false,
    }));
    const listed = view.mode === "names" ? [...folders, ...files] : files;
    const rows = view.mode === "title" ? [] : listed.slice(0, view.rows);
    const total = view.mode === "title" ? 0 : entries + (view.mode === "names" ? under.length : 0);
    return {
      node,
      role,
      bank,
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

  /** The stones of `groups` a drive not in `hidden` holds. */
  private seen(groups: readonly Group[], hidden: readonly string[]): Group[] {
    return groups.filter((group) =>
      group.members.some(({ drive }) => !hidden.includes(driveKey(drive))),
    );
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

  private async frame(ask: Asking): Promise<GraphRiverOutput> {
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
    if (focus === undefined) return lead;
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
  ): Promise<GraphRiverOutput> {
    const focus = path[path.length - 1];
    const parent = path[path.length - 2] ?? null;
    const id = (own: string) =>
      own === frame.focus
        ? focus.id
        : own === frame.parent && parent !== null
          ? parent.id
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
    return {
      ...frame,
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
  private async across(path: readonly Group[], ask: Asking): Promise<GraphRiverOutput> {
    const focus = path[path.length - 1];
    const parent = path[path.length - 2] ?? null;
    const [current, above] = await Promise.all([
      this.stone(focus, "current", null, ask),
      parent === null ? null : this.stone(parent, "parent", null, ask),
    ]);
    const all = this.seen(await this.under(focus, current.view.sort, ask.failed), ask.hidden);
    const shown = all.filter(
      ({ members }) =>
        RANK[bandOf(members.filter(({ drive }) => !ask.hidden.includes(driveKey(drive))))] >=
        RANK[ask.minPriority],
    );
    const first = ask.page * ask.pageSize;
    const drawn = shown.slice(first, first + ask.pageSize);
    const children = await Promise.all(
      drawn.map((group) => this.stone(group, "child", focus.id, ask)),
    );
    const below = all.length - shown.length;
    const bank: GraphRiverBankVm = {
      owner: focus.id,
      stones: drawn.map((group) => group.id),
      total: all.length,
      first,
      hidden_nodes: all.length - drawn.length,
      below_priority: below,
      hidden_edges: 0,
    };
    const contains = (from: string, to: string): GraphRiverEdgeVm => ({
      id: `contains:${from}:${to}`,
      relation: "contains",
      from,
      to,
      from_stone: from,
      to_stone: to,
    });
    const stones = [current, ...(above === null ? [] : [above]), ...children];
    const links = await this.links(focus, stones, ask);
    return {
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
        ...(parent === null ? [] : [contains(parent.id, focus.id)]),
        ...drawn.map((group) => contains(focus.id, group.id)),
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
      const from = id(edge.from_stone);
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
      const path = this.pathOf(drive, group.path);
      const root = this.rootGroup;
      if (root !== null && root.members.length > 1 && path[0]?.id === root.id) {
        path[0] = this.nodeOf(root);
      }
      const collection =
        group.collection == null
          ? null
          : (path.find((node) => node.id === this.idAt(drive, group.collection?.id ?? "")) ??
            this.adopt(drive, group.collection));
      return group.hits.map((hit) => ({
        node: this.adopt(drive, hit.node),
        incoming: hit.incoming,
        fileExtension: hit.file_extension,
        collection,
        path,
      }));
    });
  }

  /** One page of a search, or of a stone's members, over the drives not in `hidden`. */
  async search(question: AtlasQuestion): Promise<AtlasAnswer> {
    const { hidden = [], collection, ...input } = question;
    // What stands beside a hit in another drive: read again when a drive moved since.
    if (this.several) await this.under(await this.root(), "order", new Set());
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
    const [only] = asks;
    const wrapped = this.trunks.get(driveKey(only.drive))?.folder != null;
    if (asks.length === 1 && !this.several && !wrapped) {
      const output = await this.find(only.drive, only.input);
      return {
        hits: this.hitsOf(only.drive, output),
        count: output.count,
        next: output.next ?? null,
        failed: [],
      };
    }
    if (group !== null && !group.root && group.members.length > 1) {
      await this.under(group, "order", new Set());
    }
    const listing = group !== null && input.direct === true && !narrowed(input);
    return listing && (input.sort ?? "order") === "order" && group !== null
      ? this.list(group, asks, input, hidden)
      : this.mixed(asks, input);
  }

  /**
   * A stone's members in the drives' own order: its folders woven together, then each drive's
   * files. The cursor names the drive being listed and how far it got.
   */
  private async list(
    group: Group,
    asks: readonly Part[],
    input: Omit<GraphFindInput, "target">,
    hidden: readonly string[],
  ): Promise<AtlasAnswer> {
    const limit = input.limit ?? PAGE;
    const from: ListCursor =
      input.after == null
        ? { at: 0, after: 0, failed: [] }
        : (JSON.parse(input.after) as ListCursor);
    let { at, after } = from;
    const failed = new Set(from.failed);
    const hits: FinderHit[] = [];
    const under = this.seen(await this.under(group, "order", failed), hidden);
    if (input.after == null) {
      const holder = this.nodeOf(group, hidden);
      const path = this.path[this.path.length - 1]?.id === group.id ? this.path : [holder];
      hits.push(
        ...under.map((one) => ({
          node: this.nodeOf(one, hidden),
          incoming: 0,
          fileExtension: null,
          collection: holder,
          path,
        })),
      );
    }
    while (at < asks.length && hits.length < limit) {
      const ask = asks[at];
      try {
        const output = await this.find(ask.drive, {
          ...ask.input,
          after: after === 0 ? undefined : String(after),
        });
        hits.push(
          ...this.hitsOf(ask.drive, output).filter((hit) => hit.node.kind !== "Collection"),
        );
        if (output.next == null) [at, after] = [at + 1, 0];
        else after = Number(output.next);
      } catch (error: unknown) {
        // The other drives' files are listed; this one's wait for a Retry.
        logPart(error);
        failed.add(ask.drive.domain);
        [at, after] = [at + 1, 0];
      }
    }
    const stones = await each(asks, failed, (ask) =>
      this.stoneOf(ask.drive, ask.input.collection ?? "", "normal"),
    );
    return {
      hits,
      count: under.length + stones.reduce((sum, stone) => sum + stone.entries, 0),
      next:
        at < asks.length
          ? JSON.stringify({ at, after, failed: [...failed] } satisfies ListCursor)
          : null,
      failed: [...failed],
    };
  }

  /**
   * One question asked of several drives, their answers merged by band and sort. The cursor says
   * how far each drive was taken, by the ids given of the page it is on: whatever order a drive
   * counts its hits in, none is lost or given twice.
   */
  private async mixed(
    asks: readonly Part[],
    input: Omit<GraphFindInput, "target">,
  ): Promise<AtlasAnswer> {
    const limit = input.limit ?? PAGE;
    const sort = input.sort ?? "title";
    const cursor: Cursor =
      input.after == null ? { parts: {}, dropped: 0 } : (JSON.parse(input.after) as Cursor);
    const failed = new Set<string>();
    const open = asks
      .map((ask) => {
        const key = partKey(ask);
        const taken = cursor.parts[key] ?? { at: 0, given: [], count: 0 };
        cursor.parts[key] = taken;
        return { ...ask, taken };
      })
      .filter((ask) => ask.taken.at !== null);
    const pages = await each(open, failed, async (ask) => {
      const output = await this.find(ask.drive, {
        ...ask.input,
        limit: PAGE,
        after: ask.taken.at === 0 ? undefined : String(ask.taken.at),
      });
      ask.taken.count = output.count;
      const drawn = this.hitsOf(ask.drive, output);
      const given = new Set(ask.taken.given);
      // `find.rs` groups a page by collection: lay its hits in one order again.
      const hits = output.groups
        .flatMap((group) => group.hits.map((hit) => hit.node))
        .map((node, at) => ({ node, hit: drawn[at] }))
        .filter(({ node }) => !given.has(node.id))
        .sort((a, b) => compareIn(sort, a.node, b.node));
      return { ask, output, hits, at: 0 };
    });
    const hits: FinderHit[] = [];
    const seen = new Set<string>();
    const spent = (page: (typeof pages)[number]) => page.at >= page.hits.length;
    // A drive whose page ran out has more to say before anything after it can be placed.
    const starved = () => pages.some((page) => spent(page) && page.output.next != null);
    while (hits.length < limit && !starved()) {
      const [next] = pages
        .filter((page) => !spent(page))
        .sort((a, b) => compareIn(sort, a.hits[a.at].node, b.hits[b.at].node));
      if (next === undefined) break;
      const { node: own, hit } = next.hits[next.at];
      next.at += 1;
      next.ask.taken.given.push(own.id);
      const top = this.trunks.get(driveKey(next.ask.drive));
      if (
        own.id === next.ask.except ||
        own.id === top?.root.id ||
        own.id === top?.folder?.id ||
        seen.has(hit.node.id)
      ) {
        cursor.dropped += 1;
        continue;
      }
      seen.add(hit.node.id);
      hits.push(hit);
    }
    for (const page of pages) {
      if (!spent(page)) continue;
      page.ask.taken.at = page.output.next == null ? null : Number(page.output.next);
      page.ask.taken.given = [];
    }
    const counted = Object.values(cursor.parts).reduce((sum, part) => sum + part.count, 0);
    return {
      hits,
      count: Math.max(hits.length, counted - cursor.dropped),
      next: pages.some(({ ask }) => ask.taken.at !== null) ? JSON.stringify(cursor) : null,
      failed: [...failed],
    };
  }
}

const NOTHING: AtlasAnswer = { hits: [], count: 0, next: null, failed: [] };

/** Whether `input` asks for less than all of a collection's members. */
function narrowed(input: Omit<GraphFindInput, "target">): boolean {
  return (
    input.text != null ||
    input.kind != null ||
    [input.tags, input.priorities, input.incoming, input.outgoing, input.properties].some(
      (list) => (list?.length ?? 0) > 0,
    )
  );
}
