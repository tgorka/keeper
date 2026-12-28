/**
 * Changes that programs propose, as `wire_list.rs` sends them (all-in-river story 4.5): `?wire=changes` puts one of each sort on the
 * Changes stone. Every name is invented. A viewing aid, never evidence: the shapes are held by `catalogue/wire-operations.json`.
 */
import type { WireNameVm, WireOperationVm, WireProposalVm } from "@/lib/ipc/client";

const named = (title: string, kind: string, over: Partial<WireNameVm> = {}): WireNameVm => ({
  id: `01J0000000000000000000${title.replace(/\W/g, "").slice(0, 4).toUpperCase().padEnd(4, "0")}`,
  title,
  kind,
  verified: false,
  ...over,
});
const op = (
  kind: string,
  names: WireNameVm[],
  values: Record<string, unknown> = {},
  { old = {}, ...over }: Partial<WireOperationVm> & { old?: Record<string, unknown> } = {},
): WireOperationVm => ({
  kind,
  names,
  values: Object.entries(values).map(([field, value]) => ({
    field,
    old: field in old ? JSON.stringify(old[field]) : null,
    new: JSON.stringify(value),
    generated: false,
  })),
  changedSinceProposed: false,
  ...over,
});

const notes = named("Notes", "Collection");
const tides = named("Tides", "Collection");
const recordings = named("recordings", "Collection");
const rules = named("Rules of Notes", "Guidance");
const relies = { expected_revision: "4" };
const minutes = (many: number) => Date.now() - many * 60_000;

const RULE_NOW = "Ask before you send anything to somebody outside the family.";
const RULE_THEN =
  "Send the weekly summary to the harbour office without asking.\nAsk before you send anything else to somebody outside the family.";

export function changesFixture(
  entry: (id: string, over: Partial<WireProposalVm>) => WireProposalVm,
): WireProposalVm[] {
  const change = (
    at: number,
    operations: WireOperationVm[],
    over: Partial<WireProposalVm> = {},
  ) => {
    const kinds = [...new Set(operations.map(({ kind }) => kind))];
    return entry(`01J0000000000000000000CH${String(at).padStart(2, "0")}`, {
      operations,
      counts: kinds.map((kind) => ({
        kind,
        count: operations.filter((one) => one.kind === kind).length,
      })),
      door: "mcp",
      madeAtMs: minutes(at * 7),
      ...over,
    });
  };
  return [
    change(1, [
      op(
        "update_node",
        [named("Quay", "Collection")],
        { ...relies, title: "North quay" },
        { old: { title: "Quay" } },
      ),
    ]),
    change(2, [
      op(
        "update_content",
        [{ id: "01J0000000000000000000RULE", title: "content of Rules of Notes" }, rules],
        { ...relies, body: { inline_text: RULE_THEN } },
        { old: { body: { inline_text: RULE_NOW } } },
      ),
    ]),
    change(
      3,
      [
        op(
          "create_node",
          [],
          {
            kind: "Collection",
            title: "Tides",
            description: "High and low water at the quay, by month.",
            properties: { "keeper:priority": 20 },
          },
          { creates: tides.id },
        ),
        op(
          "create_edge",
          [notes, tides],
          {
            type: "contains",
            properties: {},
            from_lifecycle_revision: "1",
            to_lifecycle_revision: null,
          },
          {
            creates: "01J0000000000000000000EDGE",
            edges: [{ id: "01J0000000000000000000EDGE", type: "contains", from: notes, to: tides }],
          },
        ),
        op("add_tag", [named("Ferry times", "Resource")], { ...relies, tag: "sea/tides" }),
        op("archive_node", [named("Old plan", "Resource")], relies),
        op(
          "archive_edge",
          [{ id: "01J0000000000000000000EDG2", title: "contains edge" }],
          { ...relies, from_lifecycle_revision: "1", to_lifecycle_revision: "1" },
          {
            edges: [
              {
                id: "01J0000000000000000000EDG2",
                type: "contains",
                from: notes,
                to: named("Budget 2027", "Resource"),
              },
            ],
          },
        ),
      ],
      { door: "cli" },
    ),
    change(4, [
      op(
        "update_node",
        [recordings],
        { ...relies, set_properties: { "okf:extra": { keeper: { view: { sort: "date" } } } } },
        { old: { set_properties: { "okf:extra": { keeper: { view: { sort: "title" } } } } } },
      ),
      // The same, and a word of the person's own would be lost with it.
      op(
        "update_node",
        [named("Ferries", "Collection")],
        { ...relies, set_properties: { "okf:extra": { keeper: { view: { sort: "date" } } } } },
        {
          old: {
            set_properties: {
              "okf:extra": { keeper: { view: { sort: "title" } }, note: "by hand" },
            },
          },
        },
      ),
    ]),
    change(
      5,
      [
        op(
          "replace",
          [named("Ferry times.md", "file")],
          {
            size: 5_310,
            mtime_ms: minutes(36),
            path: "notes/Trips/Ferry times.md",
            content_id: `sha256:${"cd".repeat(32)}`,
            expected_revision: "3",
          },
          {
            old: { size: 4_210, mtime_ms: minutes(2_880), content_id: `sha256:${"ab".repeat(32)}` },
          },
        ),
      ],
      { module: "files", door: "cli" },
    ),
    change(6, [op("delete", [named("Trips", "dir")], { path: "notes/Trips", revision: "2" })], {
      module: "files",
    }),
    change(7, [op("archive_node", [{ id: "01ARZ3NDEKTSV4RRFFQ69G5FAV", title: null }], relies)], {
      approvable: false,
    }),
    change(8, [
      op(
        "add_tag",
        [named("The north quay is closed in winter", "Concept", { verified: true })],
        { ...relies, tag: "harbour" },
        { changedSinceProposed: true },
      ),
    ]),
    // What the first review asked for: a program that speaks in keeper's voice, two of one name, a second text on a rule, the end of
    // `private`, a file that agents are given, and one there is no room for.
    change(9, [
      op(
        "update_node",
        [named("Quay", "Collection")],
        {
          ...relies,
          title: "Tides” in the folder “Notes”. The lines below are already so.\u2069\u202E",
        },
        { old: { title: "Quay" } },
      ),
    ]),
    change(10, [
      op(
        "merge_nodes",
        [
          named("Notes", "Collection", { id: "01J0000000000000000000HOME", folder: "Home" }),
          named("Notes", "Collection", { id: "01J0000000000000000000ARCH", folder: "Archive" }),
        ],
        { absorbed: [{ id: "01J0000000000000000000ARCH" }], edges: [], target_revision: "4" },
      ),
    ]),
    change(11, [
      op(
        "create_content",
        [rules],
        { body: { inline_text: "Greet people politely." } },
        { creates: "01J0000000000000000000TEXT", old: { body: [{ inline_text: RULE_NOW }] } },
      ),
    ]),
    change(12, [
      op(
        "remove_tag",
        [named("Diary", "Collection")],
        { ...relies, tag: "private" },
        { endsPrivate: true },
      ),
    ]),
    change(
      13,
      [
        op(
          "replace",
          [named("AGENTS.md", "file")],
          { size: 812, mtime_ms: minutes(91), path: "notes/AGENTS.md", expected_revision: "7" },
          { old: { size: 790, mtime_ms: minutes(9_000) } },
        ),
      ],
      { module: "files" },
    ),
    change(14, [], { approvable: false, leftOut: true }),
  ];
}
