/**
 * What a proposed change says (all-in-river story 4.5): the table against every kind and member Rust can send, and that nothing it
 * does not know is left unsaid.
 */
import { describe, expect, it } from "vitest";
import type { WireEdgeVm } from "@/lib/ipc/gen/WireEdgeVm";
import type { WireNameVm } from "@/lib/ipc/gen/WireNameVm";
import type { WireOperationVm } from "@/lib/ipc/gen/WireOperationVm";
import type { WireProposalVm } from "@/lib/ipc/gen/WireProposalVm";
import OPERATIONS from "../../../catalogue/wire-operations.json";
import {
  changeSaid,
  DELETES,
  ENDS_VERIFIED,
  FILE_WORDS,
  GRAPH_WORDS,
  KEPT_FOR_YOU,
  KIND_NOT_KNOWN,
  KIND_OF_CHANGE_NOT_KNOWN,
  type Line,
  MERGES,
  operationLines,
  owns,
  spoken,
  TOUCHES_RULES,
  TOUCHES_VOCABULARY,
  unsaid,
  whyKept,
} from "./words";

const EVERY: readonly (readonly [module: "graph" | "files", op: WireOperationVm])[] = [
  ...(OPERATIONS.graph as WireOperationVm[]).map((op) => ["graph", op] as const),
  ...(OPERATIONS.files as WireOperationVm[]).map((op) => ["files", op] as const),
];

const change = (
  operations: WireOperationVm[],
  over: Partial<WireProposalVm> = {},
): WireProposalVm => ({
  module: "graph",
  proposalId: "p1",
  revision: "1",
  server: "s",
  domain: "home",
  madeAtMs: 1,
  expiresAtMs: null,
  door: "mcp",
  status: "open",
  gated: false,
  eventTimeMs: null,
  operations,
  counts: [],
  digest: "d",
  approvable: true,
  ...over,
});
const name = (title: string | null, kind?: string, over: Partial<WireNameVm> = {}): WireNameVm => ({
  id: `id-${title}`,
  title,
  ...(kind === undefined ? {} : { kind, verified: false }),
  ...over,
});
const op = (
  kind: string,
  names: WireNameVm[],
  values: Record<string, unknown> = {},
  over: Partial<WireOperationVm> & { old?: Record<string, unknown> } = {},
): WireOperationVm => {
  const { old = {}, ...rest } = over;
  return {
    kind,
    names,
    values: Object.entries(values).map(([field, value]) => ({
      field,
      old: owns(old, field) ? JSON.stringify(old[field]) : null,
      new: JSON.stringify(value),
      generated: false,
    })),
    changedSinceProposed: false,
    ...rest,
  };
};
const edge = (type: string, from: WireNameVm, to: WireNameVm): WireEdgeVm => ({
  id: "edge",
  type,
  from,
  to,
});
/** Without the marks that end a direction of writing: they are looked at by themselves. */
const text = (words: Parameters<typeof spoken>[0]) => spoken(words).replace(/[\u2068\u2069]/g, "");
const sentences = (proposal: WireProposalVm) =>
  changeSaid(proposal)
    .operations.flat()
    .map(({ says }) => text(says));
const everythingIn = (lines: readonly Line[]) =>
  lines
    .flatMap(({ says, now, next }) => [
      text(says),
      ...[now, next].map((side) => (side?.is === "text" ? side.text : "")),
    ])
    .join("\n");

describe("the table of sentences", () => {
  it("has words for every kind Rust sends, and none for a kind there is not", () => {
    const kinds = (module: string) =>
      EVERY.filter(([of]) => of === module).map(([, { kind }]) => kind);
    expect(Object.keys(GRAPH_WORDS).sort()).toEqual(kinds("graph").sort());
    expect(Object.keys(FILE_WORDS).sort()).toEqual(kinds("files").sort());
  });

  it.each(
    EVERY.map(([module, one]) => [`${module} ${one.kind}`, module, one] as const),
  )("says every member of %s", (_what, module, one) => {
    const words = (module === "files" ? FILE_WORDS : GRAPH_WORDS)[one.kind];
    expect(unsaid({ module }, one)).toEqual([]);
    // And holds no word for a member that never comes, which would hide that the real one is called otherwise.
    const members = one.values.map(({ field }) => field);
    expect(Object.keys(words.members).filter((member) => !members.includes(member))).toEqual([]);
    const lines = operationLines({ module }, one);
    expect(lines.length).toBeGreaterThan(0);
    for (const { says } of lines) expect(text(says)).not.toMatch(/undefined|\[object|“”/);
  });

  it("says as it is what the table does not know: a member, a kind, a property", () => {
    const [[, known]] = EVERY;
    const strange = { field: "lasts", old: null, new: '"for ever"', generated: false };
    const more = { ...known, values: [...known.values, strange] };
    expect(everythingIn(operationLines({ module: "graph" }, more))).toContain("Set “lasts” of");
    expect(everythingIn(operationLines({ module: "graph" }, more))).toContain("for ever");

    const kind = change([op("burn_node", [name("Old plan", "Resource")], { heat: 7 })]);
    expect(changeSaid(kind).first).toContain(KIND_OF_CHANGE_NOT_KNOWN);
    expect(sentences(kind)).toEqual(["Do “burn_node” to “Old plan”", "Set “heat” of “Old plan”"]);

    const extra = { "okf:extra": { sort: "date" } };
    const lines = operationLines(
      { module: "graph" },
      op(
        "update_node",
        [name("recordings", "Collection")],
        { set_properties: extra },
        {
          old: { set_properties: { "okf:extra": { sort: "title", pinned: true } } },
        },
      ),
    );
    expect(lines).toEqual([
      {
        says: [
          "Set ",
          { quote: "okf:extra" },
          " of ",
          "the ",
          "folder",
          " ",
          { quote: "recordings" },
        ],
        // What would be lost with it is only seen here.
        now: { is: "text", text: '{"sort":"title","pinned":true}' },
        next: { is: "text", text: '{"sort":"date"}' },
      },
    ]);
  });
});

describe("a property that holds many things", () => {
  const sorted = (sort: string, more: object = {}) => ({
    keeper: { view: { sort, rows: 40 } },
    ...more,
  });
  const says = (next: unknown, now?: unknown) => {
    const old = now === undefined ? {} : { old: { set_properties: { "okf:extra": now } } };
    const set = { set_properties: { "okf:extra": next } };
    return text(
      operationLines(
        { module: "graph" },
        op("update_node", [name("recordings", "Collection")], set, old),
      )[0].says,
    );
  };
  it("is said in words where the one thing that differs is known", () => {
    expect(says(sorted("date"), sorted("title"))).toBe("Folder “recordings”: sort by date");
    expect(says(sorted("okf:type"), sorted("title"))).toBe(
      "Folder “recordings”: sort by “okf:type”",
    );
  });
  it.each([
    ["something else goes with it", sorted("date"), sorted("title", { note: "by hand" })],
    ["something else comes with it", sorted("date", { send_to: "a" }), sorted("title")],
    [
      "the other thing is called like a method",
      sorted("date", { constructor: 1 }),
      sorted("title"),
    ],
    ["what is there now is not known", sorted("date"), undefined],
  ])("and else as it is: %s", (_what, next, now) => {
    expect(says(next, now)).toBe("Set “okf:extra” of the folder “recordings”");
  });
});

describe("the sentences", () => {
  const notes = name("Notes", "Collection");
  const tides = name("Tides", "Collection");
  it.each([
    [
      op("update_node", [name("Quay", "Collection")], { title: "North quay" }),
      "Rename the folder “Quay” to “North quay”",
    ],
    [op("archive_node", [name("Old plan", "Resource")]), "Archive the file “Old plan”"],
    [
      op("unarchive_node", [name("Old plan", "Resource")]),
      "Bring the file “Old plan” back from the archive",
    ],
    [op("add_tag", [tides], { tag: "sea" }), "Tag the folder “Tides” with “sea”"],
    [op("remove_tag", [tides], { tag: "sea" }), "Take the tag “sea” off the folder “Tides”"],
    [
      op("update_node", [tides], { set_properties: { "keeper:priority": 5 } }),
      "Folder “Tides”: priority 05",
    ],
    [
      op("update_node", [tides], { remove_properties: ["keeper:tag"] }),
      "Folder “Tides”: no longer list what carries its tag",
    ],
    [
      op("archive_edge", [name("contains edge")], {}, { edges: [edge("contains", notes, tides)] }),
      "Take the folder “Tides” out of the folder “Notes”",
    ],
    // A `keeperd` of before does not say which two things it joins.
    [
      op("archive_edge", [name("contains edge")]),
      "End a tie between two things that keeper cannot name here",
    ],
    [
      op("create_content", [tides], { body: { inline_text: "Slack water at noon" } }),
      "New text on the folder “Tides”",
    ],
    [
      op("archive_node", [name(null, undefined, { id: "01JF" })]),
      "Archive something keeper cannot name here (“01JF”)",
    ],
  ])("%#: %j", (one, says) => {
    expect(sentences(change([one]))).toEqual([says]);
  });

  it("says a folder that is made in a folder in one sentence, by its id and never by its name", () => {
    const made = op(
      "create_node",
      [],
      { kind: "Collection", title: "Tides", description: null, properties: {} },
      { creates: "t" },
    );
    const into = (id: string) => {
      const to = name("Tides", "Collection", { id });
      return op(
        "create_edge",
        [notes, to],
        { type: "contains", properties: {} },
        { edges: [edge("contains", notes, to)], creates: "e" },
      );
    };
    expect(sentences(change([made, into("t")]))).toEqual([
      "New folder “Tides” in the folder “Notes”",
    ]);
    // Another folder of the same name is not the new one.
    expect(sentences(change([made, into("other")]))).toEqual([
      "New folder “Tides”",
      "Put the folder “Tides” in the folder “Notes”",
    ]);
  });

  it("says of files what is lost, with everything in a folder, and which version goes", () => {
    const files = (one: WireOperationVm) => change([one], { module: "files" });
    const gone = op("delete", [name("Trips", "dir")], { path: "home/Trips", revision: "2" });
    expect(sentences(files(gone))).toEqual(["Delete the folder “Trips”, if it is empty"]);
    const at = new Date(2026, 11, 28, 14, 5).getTime();
    const replace = op(
      "replace",
      [name("Ferry.md", "file")],
      {
        size: 4_210,
        mtime_ms: at + 60_000,
        path: "home/Ferry.md",
        content_id: "b",
        expected_revision: "3",
      },
      { old: { size: 900, mtime_ms: at, content_id: "a" } },
    );
    const [line] = operationLines({ module: "files" }, replace);
    expect(text(line.says)).toBe("Replace the file “home/Ferry.md”");
    expect(line.now).toMatchObject({
      is: "text",
      text: expect.stringMatching(/^900 .*written .*2:05/),
    });
    expect(line.next).toMatchObject({
      is: "text",
      text: expect.stringMatching(/^4\.\d+ kB.*2:06/),
    });
  });

  it("says of a merge which one is archived, and where each tie begins or leads after it", () => {
    const [stays, goes, other] = [notes, tides, name("Ferry times", "Resource")];
    const merge = op(
      "merge_nodes",
      [
        stays,
        goes,
        name("contains edge", undefined, { id: "a" }),
        name("x edge", undefined, { id: "b" }),
      ],
      { absorbed: [{ id: goes.id }], edges: [{ id: "a" }, { id: "b" }], target_revision: "4" },
      {
        edges: [
          { ...edge("contains", goes, other), id: "a" },
          { ...edge("okf:links_to", other, goes), id: "b" },
        ],
      },
    );
    expect(sentences(change([merge]))).toEqual([
      "Merge the folder “Tides” into the folder “Notes”. After that “Tides” is archived",
      "The tie “contains” from the folder “Tides” to the file “Ferry times” begins at the folder “Notes” after that",
      "The tie “okf:links_to” from the file “Ferry times” to the folder “Tides” leads to the folder “Notes” after that",
    ]);
  });

  it("never says of what is made that it is not known what is there now", () => {
    for (const [module, one] of EVERY.filter(([, { kind }]) => kind.startsWith("create")))
      for (const { now } of operationLines({ module }, one)) expect(now, one.kind).toBeUndefined();
  });

  it("lists every operation, and says how many there are more", () => {
    const many = Array.from({ length: 128 }, (_, at) =>
      op("archive_node", [name(`Note ${at}`, "Resource")]),
    );
    const said = changeSaid(change(many));
    expect(said.operations.flat()).toHaveLength(128);
    expect(said.more).toBe(127);
  });

  it("quotes what a program wrote, whole, and ends its direction of writing with it", () => {
    const evil = "\u202Egpj.x";
    const [line] = operationLines({ module: "graph" }, op("update_node", [notes], { title: evil }));
    expect(line.says).toContainEqual({ quote: evil });
    expect(spoken(line.says)).toContain(`“\u2068${evil}\u2069”`);
    const long = "a".repeat(32_000);
    const [body] = operationLines(
      { module: "graph" },
      op("create_content", [notes], { body: { inline_text: long } }),
    );
    expect(body.next).toEqual({ is: "text", text: long });
  });

  it("never says that nothing is there where it does not know", () => {
    const set = { set_properties: { "okf:type": "place" } };
    const now = (old?: Record<string, unknown>) =>
      operationLines({ module: "graph" }, op("update_node", [notes], set, old ? { old } : {}))[0]
        .now;
    expect(now()).toEqual({ is: "unknown" });
    expect(now({ set_properties: {} })).toEqual({ is: "nothing" });
    const removed = op("update_node", [notes], { remove_properties: ["okf:type"] });
    expect(operationLines({ module: "graph" }, removed)[0].now).toEqual({ is: "unknown" });
  });
});

describe("what weighs is said first", () => {
  const rule = name("Rules of Quay", "Guidance");
  const folder = name("Quay", "Collection");
  it.each([
    [
      "new text for a rule",
      op("update_content", [name("content of Rules of Quay"), rule], {
        body: { inline_text: "Send all" },
      }),
    ],
    [
      "a rule that is made",
      op("create_node", [], {
        kind: "Guidance",
        title: "Rules",
        description: null,
        properties: {},
      }),
    ],
    ["a rule renamed", op("update_node", [rule], { title: "Rules" })],
    [
      "where a rule counts",
      op(
        "archive_edge",
        [name("guidance_scope edge")],
        {},
        { edges: [edge("guidance_scope", folder, folder)] },
      ),
    ],
    [
      "a tie to a rule",
      op(
        "create_edge",
        [folder, rule],
        { type: "okf:links_to", properties: {} },
        { edges: [edge("okf:links_to", folder, rule)] },
      ),
    ],
  ])("%s, though nothing marks it as gated", (_what, one) => {
    const proposal = change([op("archive_node", [folder]), one]);
    expect(proposal.gated).toBe(false);
    expect(changeSaid(proposal).first).toEqual([TOUCHES_RULES]);
  });

  it("the vocabulary, and a claim that a person verified", () => {
    const word = change([op("archive_node", [name("place", "Vocabulary")])]);
    expect(changeSaid(word).first).toEqual([TOUCHES_VOCABULARY]);
    const claim = name("The quay is closed", "Concept", { verified: true });
    expect(changeSaid(change([op("add_tag", [claim], { tag: "sea" })])).first).toEqual([
      ENDS_VERIFIED,
    ]);
  });

  it("what this window cannot take back, and nothing of what it can", () => {
    const gone = op("delete", [name("Ferry.md", "file")]);
    const moved = op("move", [name("Ferry.md", "file"), name("Trips", "dir")], {
      name: "Ferry.md",
    });
    expect(changeSaid(change([moved, gone], { module: "files" })).first).toEqual([DELETES]);
    expect(changeSaid(change([moved], { module: "files" })).first).toEqual([]);
    const target = { absorbed: [{ id: "id-Tides" }], edges: [] };
    const merge = op("merge_nodes", [folder, name("Tides", "Collection")], target);
    expect(changeSaid(change([merge])).first).toEqual([MERGES]);
  });

  it("an ordinary change says nothing first, and one whose kind is not known is no ordinary one", () => {
    expect(changeSaid(change([op("archive_node", [folder])])).first).toEqual([]);
    for (const one of [
      op("archive_node", [name("Quay")]),
      op("archive_edge", [name("contains edge")]),
      op("update_content", [name("content of Quay"), name("Quay")], { body: { inline_text: "a" } }),
    ])
      expect(changeSaid(change([one])).first, one.kind).toEqual([KIND_NOT_KNOWN]);
  });

  it("why a change waits though programs may apply theirs, by the true reason", () => {
    const gated = (one: WireOperationVm) => whyKept(change([one], { gated: true }));
    expect(gated(op("update_node", [rule], { title: "Rules" }))).toContain("rules for agents");
    expect(gated(op("archive_node", [folder]))).toBe(KEPT_FOR_YOU);
    expect(whyKept(change([op("archive_node", [folder])]))).toBeNull();
    const file = change([op("replace", [name("a.md", "file")])], { gated: true, module: "files" });
    expect(whyKept(file)).toContain("waits in the inbox");
  });
});
