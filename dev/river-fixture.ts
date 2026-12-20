/**
 * A drive for the river map without Rust (journey E02 S2): `tgdrive › Notes › Journal › 2026`, the
 * shape of Flow A in EXPERIENCE.md, and a `graph.river` that frames it as the graph module does —
 * the path from the root, the parent, one page of child collections by priority band (Journey) or
 * the children and unfolded banks within the budget (Chart), each stone's rows by its display mode,
 * the hidden counts and the `contains` edges between drawn stones.
 *
 * The browser rig answers `graph.river` with it (`dev/mock-shell.ts`), and the journey's tests read
 * it through a fake `CoreClient`. It is a fixture: the contract is `keeper-graph`'s `river.rs`.
 */
import type {
  GraphLocatorVm,
  GraphRiverBankVm,
  GraphRiverEdgeVm,
  GraphRiverInput,
  GraphRiverNodeVm,
  GraphRiverOutput,
  GraphRiverPriority,
  GraphRiverStoneVm,
  GraphStoneMode,
  GraphViewNodeOutput,
  ViewNode,
} from "@/lib/core/gen/operations";

export const RIVER_DOMAIN = { domain: "tgdrive", server: "https://hq.example" };

interface FixtureNode {
  id: string;
  title: string;
  collection: boolean;
  importance?: number;
  date?: string;
  view?: { mode: GraphStoneMode; rows: number };
  members: string[];
}

const NODES = new Map<string, FixtureNode>();
const PARENT = new Map<string, string>();

function add(
  id: string,
  title: string,
  parent: string | null,
  extra: Partial<Omit<FixtureNode, "id" | "title" | "members">> = {},
): string {
  NODES.set(id, { id, title, collection: true, members: [], ...extra });
  if (parent !== null) {
    PARENT.set(id, parent);
    NODES.get(parent)?.members.push(id);
  }
  return id;
}

function file(parent: string, id: string, title: string, date?: string): string {
  return add(id, title, parent, { collection: false, date });
}

const HIGH = 80;
const LOW = 20;

export const RIVER_IDS = {
  root: add("n-root", "tgdrive", null),
  notes: "n-notes",
  agents: "n-agents",
  journal: "n-journal",
  y2026: "n-2026",
  work: "n-work",
} as const;

// The root: twelve collections, four of them low; three root files.
add(RIVER_IDS.notes, "Notes", RIVER_IDS.root, { importance: 90 });
add("n-sessions", "Session records", RIVER_IDS.root, { importance: HIGH });
add("n-inbox", "Inbox", RIVER_IDS.root, { importance: HIGH });
add(RIVER_IDS.agents, "Agents", RIVER_IDS.root, { importance: 70 });
add("n-own-media", "Own media", RIVER_IDS.root);
add("n-tasks", "Tasks", RIVER_IDS.root);
add("n-consumed", "Consumed media", RIVER_IDS.root);
add("n-output", "Professional output", RIVER_IDS.root);
for (let i = 0; i < 4; i += 1)
  add(`n-root-old-${i}`, `Archive ${i}`, RIVER_IDS.root, { importance: LOW });
file(RIVER_IDS.root, "f-readme", "README", "2026-12-01");
file(RIVER_IDS.root, "f-todo", "Todo", "2026-12-10");
file(RIVER_IDS.root, "f-keys", "Keys", "2026-11-02");

// Notes: eleven collections, four low.
add(RIVER_IDS.journal, "Journal", RIVER_IDS.notes, { importance: HIGH });
add(RIVER_IDS.work, "Work", RIVER_IDS.notes, { importance: 90 });
add("n-study", "Study", RIVER_IDS.notes);
add("n-events", "Events", RIVER_IDS.notes);
add("n-recipes", "Recipes", RIVER_IDS.notes);
add("n-travel", "Travel", RIVER_IDS.notes);
add("n-notes-inbox", "Inbox", RIVER_IDS.notes);
for (let i = 0; i < 4; i += 1)
  add(`n-notes-old-${i}`, `Old ${i}`, RIVER_IDS.notes, { importance: LOW });
file(RIVER_IDS.work, "f-pier", "Pier schedule", "2026-12-04");
file(RIVER_IDS.work, "f-survey", "Survey brief", "2026-11-28");
file("n-study", "f-tidal", "Tidal cycles", "2026-10-02");
file("n-study", "f-plan", "Survey plan", "2026-09-12");
file("n-events", "f-harbor-day", "Harbor day", "2026-08-01");
file("n-events", "f-winter-talks", "Winter talks", "2026-12-02");

// Journal: five years.
for (const year of ["2026", "2025", "2024", "2023", "2022"]) {
  add(`n-${year}`, year, RIVER_IDS.journal, {
    importance: year === "2026" ? HIGH : undefined,
    view: year === "2026" ? { mode: "records", rows: 4 } : undefined,
  });
}
file("n-2025", "f-walking", "Walking notes", "2025-12-20");
file("n-2025", "f-west", "West shore", "2025-11-03");

// 2026: thirty-two entries, newest first.
const ENTRIES: [string, string][] = [
  ["Harbor walk", "2026-12-18"],
  ["Winter light", "2026-12-16"],
  ["Pilot station", "2026-12-13"],
  ["Jetty repairs", "2026-12-11"],
];
ENTRIES.forEach(([title, date], i) => {
  file(RIVER_IDS.y2026, `f-2026-${i}`, title, date);
});
for (let i = ENTRIES.length; i < 32; i += 1) {
  const day = String(Math.max(1, 10 - Math.floor(i / 4))).padStart(2, "0");
  const month = String(12 - Math.floor(i / 8)).padStart(2, "0");
  file(RIVER_IDS.y2026, `f-2026-${i}`, `Entry ${i + 1}`, `2026-${month}-${day}`);
}

// Agents: children for Chart's unfold.
add("n-workflows", "Workflows", RIVER_IDS.agents);
add("n-nixi", "Nixi", RIVER_IDS.agents);
add("n-templates", "Templates", RIVER_IDS.agents);

/** `okf:importance` read in bands (RJ/AD-4): high ≥ 67, low ≤ 33, absent normal. */
function band(node: FixtureNode): GraphRiverPriority {
  const value = node.importance;
  if (value === undefined) return "normal";
  if (value >= 67) return "high";
  if (value <= 33) return "low";
  return "normal";
}

const RANK: Record<GraphRiverPriority, number> = { high: 2, normal: 1, low: 0 };

function nodeVm(node: FixtureNode): GraphRiverNodeVm {
  return {
    id: node.id,
    title: node.title,
    kind: node.collection ? "Collection" : "Resource",
    link: `keeper://d/${RIVER_DOMAIN.domain}/node/${node.id}`,
    priority: band(node),
    importance: node.importance ?? null,
    date: node.date ?? null,
  };
}

function get(id: string): FixtureNode {
  const node = NODES.get(id);
  if (node === undefined) {
    throw {
      code: "NOT_FOUND",
      reason: "unknown_node",
      message: "This node is not in this drive.",
      retryable: false,
    };
  }
  return node;
}

/** A collection's member collections by band (stable within one), then its entries. */
function memberCollections(node: FixtureNode): FixtureNode[] {
  return node.members
    .map(get)
    .filter((member) => member.collection)
    .sort((a, b) => RANK[band(b)] - RANK[band(a)]);
}

function entries(node: FixtureNode): FixtureNode[] {
  return node.members
    .map(get)
    .filter((member) => !member.collection)
    .sort((a, b) => (b.date ?? "").localeCompare(a.date ?? ""));
}

let revision = 0;

/** Count a change, as a replica commit would: the next frame reads a new revision. */
export function bumpRiverRevision(): void {
  revision += 1;
}

/** One frame of the fixture drive, as `graph.river` answers it. */
export function riverFrame(input: GraphRiverInput): GraphRiverOutput {
  const layout = input.layout ?? "journey";
  const minPriority = input.min_priority ?? "normal";
  const threshold = RANK[minPriority];
  const budget = input.budget ?? 9;
  const page = input.page ?? 0;
  let focus = get(input.focus ?? RIVER_IDS.root);
  if (!focus.collection) focus = get(PARENT.get(focus.id) ?? RIVER_IDS.root);
  const path: FixtureNode[] = [];
  for (let at: string | undefined = focus.id; at !== undefined; at = PARENT.get(at)) {
    path.unshift(get(at));
  }
  const parentId = PARENT.get(focus.id);
  const parent = parentId === undefined || budget < 2 ? undefined : get(parentId);
  let room = budget - 1 - (parent === undefined ? 0 : 1);

  const shown = (node: FixtureNode) => RANK[band(node)] >= threshold;
  const stones: GraphRiverStoneVm[] = [];
  const banks: GraphRiverBankVm[] = [];
  const edges: GraphRiverEdgeVm[] = [];
  const unfold = new Set(layout === "chart" ? (input.unfold ?? []) : []);

  const stoneOf = (node: FixtureNode, role: GraphRiverStoneVm["role"], bank: string | null) => {
    const stored = node.view !== undefined;
    // As `river.rs`' `view_of`: the layout's default, the stored view, then the frame's override.
    const mode: GraphStoneMode =
      input.mode ?? node.view?.mode ?? (layout === "chart" ? "title" : "names");
    const rows = input.rows_per_stone ?? node.view?.rows ?? 2;
    const collections = memberCollections(node);
    const files = entries(node);
    const listed =
      mode === "records"
        ? files
        : mode === "names"
          ? [...collections, ...files]
          : ([] as FixtureNode[]);
    const rowNodes = listed.slice(0, rows);
    const below = [...collections, ...files].filter((member) => !shown(member)).length;
    const stone: GraphRiverStoneVm = {
      node: nodeVm(node),
      role,
      bank,
      view: { mode, rows, sort: "order", stored },
      collections: collections.length,
      entries: files.length,
      rows: rowNodes.map((row) => ({ node: nodeVm(row), incoming: 0, selected: false })),
      hidden_nodes: listed.length - rowNodes.length,
      below_priority: below,
      hidden_edges: 0,
      unfolded: unfold.has(node.id),
    };
    stones.push(stone);
    return stone;
  };
  const contains = (from: string, to: string) =>
    edges.push({
      id: `e-${from}-${to}`,
      relation: "contains",
      from,
      to,
      from_stone: from,
      to_stone: to,
    });

  stoneOf(focus, "current", null);
  if (parent !== undefined) {
    stoneOf(parent, "parent", null);
    contains(parent.id, focus.id);
  }

  const bankFor = (owner: FixtureNode, drawn: FixtureNode[], first: number): GraphRiverBankVm => {
    const all = memberCollections(owner);
    const below = all.filter((member) => !shown(member)).length;
    const drawnBelow = drawn.filter((member) => !shown(member)).length;
    return {
      owner: owner.id,
      stones: drawn.map((member) => member.id),
      total: all.length,
      first,
      hidden_nodes: all.length - drawn.length,
      below_priority: below - drawnBelow,
      hidden_edges: 0,
    };
  };

  if (layout === "journey") {
    const size = Math.min(input.page_size ?? 4, Math.max(room, 0));
    const reachable = memberCollections(focus).filter(shown);
    const drawn = reachable.slice(page * size, page * size + size);
    for (const child of drawn) {
      stoneOf(child, "child", focus.id);
      contains(focus.id, child.id);
    }
    banks.push(bankFor(focus, drawn, page * size));
  } else {
    // The children bank and each unfolded child's bank, filled round-robin within the room.
    const owners = [focus, ...memberCollections(focus).filter((c) => unfold.has(c.id))];
    const queues = owners.map((owner) => memberCollections(owner).filter(shown));
    const drawn: FixtureNode[][] = owners.map(() => []);
    let progressed = true;
    while (room > 0 && progressed) {
      progressed = false;
      for (let i = 0; i < queues.length && room > 0; i += 1) {
        // An unfolded owner's bank fills once its owner is drawn.
        if (i > 0 && !drawn[0].includes(owners[i])) continue;
        const next = queues[i].shift();
        if (next === undefined) continue;
        drawn[i].push(next);
        room -= 1;
        progressed = true;
      }
    }
    owners.forEach((owner, i) => {
      if (i > 0 && !drawn[0].includes(owner)) return;
      for (const child of drawn[i]) {
        stoneOf(child, "child", owner.id);
        contains(owner.id, child.id);
      }
      banks.push(bankFor(owner, drawn[i], 0));
    });
  }

  return {
    ok: true,
    domain: RIVER_DOMAIN.domain,
    revision: String(revision),
    layout,
    budget,
    page,
    min_priority: minPriority,
    path: path.map(nodeVm),
    focus: focus.id,
    parent: parent?.id ?? null,
    selected: null,
    stones,
    banks,
    edges,
    hidden_nodes: banks.reduce((sum, bank) => sum + bank.hidden_nodes, 0),
    hidden_edges: 0,
    below_priority: banks.reduce((sum, bank) => sum + bank.below_priority, 0),
  };
}

/**
 * The leaves the viewer opens (journey E02 S4): each 2026 record a drive file of one format — the
 * Markdown, HTML (with a script and an iframe the inert allowlist drops), PDF and TOML of the
 * matrix. Every other leaf has a Markdown body; a collection has no file.
 */
const LEAF_FORMATS: Record<string, { format: string; text: string | null }> = {
  "f-2026-0": {
    format: "markdown",
    text: "# Harbor walk\n\nAt first light, we followed the old seawall to the north pier.\n",
  },
  "f-2026-1": {
    format: "html",
    text: '<h1>Winter light</h1><p>The low sun.</p><script>fetch("https://x.example/")</script><iframe src="https://x.example/"></iframe>',
  },
  "f-2026-2": { format: "pdf", text: null },
  "f-2026-3": { format: "toml", text: '[jetty]\nrepairs = "11 Dec"\n' },
};

/** The drive entry id of leaf `id`: the fixture's locator. */
export const leafEntryId = (id: string) => `e-${id}`;

/** A leaf's locator, or `null` for a collection. */
function locatorOf(node: FixtureNode): GraphLocatorVm | null {
  if (node.collection) return null;
  const format = LEAF_FORMATS[node.id]?.format ?? "markdown";
  const entry = leafEntryId(node.id);
  return {
    kind: "file",
    management: "drive",
    locator: `files:${RIVER_DOMAIN.domain}/${entry}`,
    entry_id: entry,
    format,
  };
}

/** `graph.view_node` over the fixture drive: the inspector's model, enough for the viewer. */
export function riverViewNode(input: ViewNode): GraphViewNodeOutput {
  const node = get(input.node);
  const parentId = PARENT.get(node.id);
  return {
    ok: true,
    domain: RIVER_DOMAIN.domain,
    revision: String(revision),
    node: nodeVm(node),
    parent: parentId === undefined ? null : nodeVm(get(parentId)),
    lifecycle: "active",
    editable: false,
    properties: [],
    tags: [],
    incoming: [],
    incoming_total: 0,
    locator: locatorOf(node),
  };
}

/** The text of the fixture file with entry id `entryId`, as `files_readonly_text` answers it. */
export function riverLeafText(entryId: string): string | null {
  const id = entryId.replace(/^e-/, "");
  const node = NODES.get(id);
  if (node === undefined || node.collection) return null;
  const leaf = LEAF_FORMATS[id];
  if (leaf !== undefined) return leaf.text;
  return `# ${node.title}\n\nA note of ${node.date ?? "this year"}.\n`;
}
