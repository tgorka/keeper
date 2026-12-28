/**
 * What a proposed change says (all-in-river story 4.5): the table against every kind and member Rust can send, and that nothing it
 * does not know is left unsaid.
 */
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import type { WireEdgeVm } from "@/lib/ipc/gen/WireEdgeVm";
import type { WireNameVm } from "@/lib/ipc/gen/WireNameVm";
import type { WireOperationVm } from "@/lib/ipc/gen/WireOperationVm";
import type { WireProposalVm } from "@/lib/ipc/gen/WireProposalVm";
import OPERATIONS from "../../../catalogue/wire-operations.json";
import {
  changeSaid,
  DELETES,
  ENDS_PRIVATE,
  ENDS_RULES,
  ENDS_VERIFIED,
  FILE_WORDS,
  FILES_FOR_AGENTS,
  GRAPH_WORDS,
  KEPT_FOR_YOU,
  KIND_NOT_KNOWN,
  KIND_OF_CHANGE_NOT_KNOWN,
  type Line,
  MERGES,
  MOVES_RULES,
  operationLines,
  owns,
  RULE_TEXTS_NOT_KNOWN,
  ruleTextsUnknown,
  STARTS_RULES,
  spoken,
  TAKEN_TEXT,
  TOLD_TO_AGENTS,
  TOO_LARGE,
  TOUCHES_RULES,
  TOUCHES_VOCABULARY,
  TWO_TEXTS,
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
      "New folder “Tides” (“t”)",
      "Put the folder “Tides” (“other”) in the folder “Notes”",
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
      "Merge the folder “Tides” into the folder “Notes”. After that “Tides” is archived, with its text, its description and its tags: only its ties move",
      "The tie “contains” from the folder “Tides” to the file “Ferry times” begins at the folder “Notes” after that",
      "The tie “okf:links_to” from the file “Ferry times” to the folder “Tides” leads to the folder “Notes” after that",
    ]);
  });

  it("never says of what is made that it is not known what is there now", () => {
    for (const [module, one] of EVERY.filter(
      ([, { kind }]) => kind.startsWith("create") && kind !== "create_content",
    ))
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
    expect(spoken(line.says)).toContain("“\u2068[U+202E]gpj.x\u2069”");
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

  it("why a change waits though programs may apply theirs, by the gate that kept it", () => {
    const kept = (over: Partial<WireProposalVm>) => whyKept(change([], { gated: true, ...over }));
    expect(kept({ gatedBy: "rules" })).toContain("rules for agents");
    // The review's own: a private file outside the inbox is replaced.
    expect(kept({ module: "files", gatedBy: "private" })).toContain("marked private");
    expect(kept({ module: "files", gatedBy: "inbox" })).toContain("waits in the inbox");
    expect(kept({})).toBe(KEPT_FOR_YOU);
    expect(whyKept(change([], { gatedBy: "rules" }))).toBeNull();
  });
});

describe("what the first review found", () => {
  const rule = name("Rules of Quay", "Guidance");
  const inline = (text: string) => ({ inline_text: text });
  const taken = { reference: { resource_node_id: "id-Diary", observed_revision: "4" } };
  const first = (...operations: WireOperationVm[]) => changeSaid(change(operations)).first;

  it("2: tells two of one name apart, by the folder each lies in or by the id", () => {
    const notes = (id: string, folder?: string) => name("Notes", "Collection", { id, folder });
    const merge = (into: WireNameVm, gone: WireNameVm) => {
      const all = { absorbed: [{ id: gone.id }], edges: [], target_revision: "1" };
      return sentences(change([op("merge_nodes", [into, gone], all)]))[0];
    };
    const [home, archive] = [notes("a", "Home"), notes("b", "Archive")];
    expect(merge(home, archive)).toMatch(
      /^Merge the folder “Notes” \(in “Archive”\) into the folder “Notes” \(in “Home”\)\. After that “Notes” \(in “Archive”\) is archived/,
    );
    expect(merge(archive, home)).toMatch(
      /^Merge the folder “Notes” \(in “Home”\) into the folder “Notes” \(in “Archive”\)/,
    );
    for (const other of [notes("b", "Home"), notes("b")])
      expect(merge(home, other)).toMatch(
        /^Merge the folder “Notes” \(“b”\) into the folder “Notes” \(“a”\)/,
      );
    // One that only looks the same is one of the same name, and one alone needs nothing.
    expect(merge(home, name("Notes\u200B", "Collection", { id: "c" }))).toContain(
      "“Notes[U+200B]”",
    );
    expect(sentences(change([op("archive_node", [home])]))).toEqual(["Archive the folder “Notes”"]);
  });

  it("3: shows the text that stands on a rule already, and says that two reach no agent", () => {
    const add = (old?: unknown, owner = rule) =>
      op(
        "create_content",
        [owner],
        { body: inline("Greet people politely.") },
        old === undefined ? {} : { old: { body: old } },
      );
    const beside = change([add([inline("Never send anything from here")])]);
    expect(changeSaid(beside).first).toEqual([TOUCHES_RULES, TWO_TEXTS]);
    expect(changeSaid(beside).operations.flat()[1]).toMatchObject({
      now: { is: "text", text: "Never send anything from here" },
    });
    expect(sentences(beside)[1]).toBe(
      "A text that stands on the rule for agents “Rules of Quay” already, and stays",
    );
    // The first text of a rule is an ordinary one; two in one change are two.
    expect(first(add([]))).toEqual([TOUCHES_RULES]);
    expect(first(add([]), add([]))).toContain(TWO_TEXTS);
    // On a folder it is no rule, and where it is not known nothing is claimed.
    expect(first(add([inline("a")], name("Quay", "Collection")))).toEqual([]);
    expect(changeSaid(change([add()])).operations.flat()[0].now).toEqual({ is: "unknown" });
  });

  it("11: names the file a text is taken from, and says that a rule loses its text by it", () => {
    const mentions = [name("Diary", "Resource")];
    const put = (owner: WireNameVm, known = mentions) =>
      op(
        "update_content",
        [name("content of it"), owner],
        { body: taken },
        { old: { body: inline("Ask") }, mentions: known },
      );
    const [line] = changeSaid(change([put(rule)])).operations.flat();
    expect(line.next).toEqual({ is: "taken", from: ["the ", "file", " ", { quote: "Diary" }] });
    expect(first(put(rule))).toEqual([TOUCHES_RULES, TAKEN_TEXT]);
    expect(first(put(name("Quay", "Collection")))).toEqual([]);
    const [unknown] = changeSaid(change([put(rule, [])])).operations.flat();
    expect(unknown.next).toMatchObject({
      is: "taken",
      from: expect.arrayContaining([{ quote: "id-Diary" }]),
    });
  });

  it("5: says first that something may stop being private, by Rust's word alone", () => {
    const untag = op("remove_tag", [name("Diary", "Collection")], { tag: "private" });
    expect(first({ ...untag, endsPrivate: true })).toEqual([ENDS_PRIVATE]);
    expect(first(untag)).toEqual([]);
    const file = change(
      [op("move", [name("a.md", "file"), name("Trips", "dir")], {}, { endsPrivate: true })],
      { module: "files" },
    );
    expect(changeSaid(file).first).toEqual([ENDS_PRIVATE]);
  });

  it("6: a tie to a verified claim leaves it verified", () => {
    const claim = name("The quay is closed", "Concept", { verified: true });
    const folder = name("recordings", "Collection");
    const tie = op(
      "create_edge",
      [folder, claim],
      { type: "contains", properties: {} },
      { edges: [edge("contains", folder, claim)] },
    );
    expect(first(tie)).toEqual([]);
    expect(first(op("archive_node", [claim]))).toEqual([ENDS_VERIFIED]);
  });

  it("9: says that the order changes only where it does", () => {
    const set = (next: unknown, had: unknown) =>
      sentences(
        change([
          op(
            "update_node",
            [name("recordings", "Collection")],
            { set_properties: { "okf:extra": next } },
            { old: { set_properties: { "okf:extra": had } } },
          ),
        ]),
      )[0];
    const view = { keeper: { view: { sort: "date" } } };
    expect(set({ ...view, "keeper.view.sort": "x" }, view)).toBe(
      "Set “okf:extra” of the folder “recordings”",
    );
    expect(set(view, { keeper: { view: { sort: "title" } } })).toBe(
      "Folder “recordings”: sort by date",
    );
  });

  it("10: says where rules stop counting, and what agents are told by its name", () => {
    const place = (rules: "own" | "above" | "none") => name("Quay", "Collection", { rules });
    expect(first(op("archive_node", [place("own")]))).toEqual([ENDS_RULES]);
    for (const rules of ["above", "none"] as const)
      expect(first(op("archive_node", [place(rules)])), rules).toEqual([]);
    const out = (from: WireNameVm) =>
      op(
        "archive_edge",
        [name("contains edge")],
        {},
        { edges: [edge("contains", from, name("Diary", "Resource"))] },
      );
    expect(first(out(place("above")))).toEqual([MOVES_RULES]);
    expect(first(out(place("none")))).toEqual([]);
    const merge = op("merge_nodes", [name("Home", "Collection"), place("above")], {
      absorbed: [],
      edges: [],
    });
    expect(first(merge)).toEqual([MOVES_RULES, MERGES]);
    const files = (kind: string, title: string, values = {}, over: Partial<WireNameVm> = {}) =>
      changeSaid(
        change([op(kind, [name(title, "file", over), name("Trips", "dir")], values)], {
          module: "files",
        }),
      ).first;
    for (const file of [...FILES_FOR_AGENTS, "claude.MD"])
      expect(files("replace", file), file).toEqual([TOLD_TO_AGENTS]);
    expect(files("move", "a.md", { name: "AGENTS.md" })).toEqual([TOLD_TO_AGENTS]);
    expect(files("move", "a.md", { name: "a.md" }, { rules: "above" })).toEqual([MOVES_RULES]);
    expect(files("replace", "agents-of-change.md")).toEqual([]);
  });

  it("10: knows every name that keeper itself gives to agents", () => {
    const source = readFileSync("src-tauri/crates/keeper-agents/src/bots/context_files.rs", "utf8");
    const list = /CONTEXT_FILE_NAMES: \[&str; \d+\] = \[([^\]]+)\]/.exec(source)?.[1] ?? "";
    const names = [...list.matchAll(/"([^"]+)"/g)].map(([, file]) => file);
    expect(names.length).toBeGreaterThan(3);
    expect(FILES_FOR_AGENTS).toEqual(expect.arrayContaining(names));
  });

  it("small: a property called constructor, an empty text, the text 5, and a file whose place is not known", () => {
    const set = (next: unknown, had: object) => {
      const [line] = changeSaid(
        change([
          op(
            "update_node",
            [name("Quay", "Collection")],
            { set_properties: next },
            { old: { set_properties: had } },
          ),
        ]),
      ).operations.flat();
      return [line.now, line.next];
    };
    expect(set({ constructor: "a" }, {})[0]).toEqual({ is: "nothing" });
    expect(set({ a: "" }, { a: null })).toEqual([{ is: "nothing" }, { is: "text", text: "" }]);
    expect(set({ a: "5" }, { a: 5 })).toEqual([
      { is: "text", text: "5" },
      { is: "text", text: '"5"' },
    ]);
    const back = change([op("restore", [name("a.md", "file")])], { module: "files" });
    expect(sentences(back)[1]).toBe("keeper cannot say here where this file lies");
  });

  it("4: says of one there is no room for that it is so, and what makes room", () => {
    const said = changeSaid(change([], { leftOut: true, approvable: false }));
    expect(text(said.head)).toBe("A change the list has no room to show now");
    expect(TOO_LARGE).toContain("deciding them first");
    expect(TOO_LARGE).toContain("too large");
  });
});

describe("what the second review found", () => {
  const rule = name("Rules of Quay", "Guidance");
  const inline = (body: string) => ({ inline_text: body });

  it("1: warns and marks ruleTextsUnknown when create_content on an existing rule has no old texts", () => {
    const existing = change([op("create_content", [rule], { body: inline("Greet.") })]);
    expect(changeSaid(existing).first).toContain(RULE_TEXTS_NOT_KNOWN);
    expect(ruleTextsUnknown(existing)).toBe(true);
    // A rule created in the same change has no prior texts to miss.
    const fresh = change([
      op("create_node", [], { kind: "Guidance", title: "New rule" }, { creates: "id-new" }),
      op("create_content", [name("New rule", "Guidance", { id: "id-new" })], {
        body: inline("Greet."),
      }),
    ]);
    expect(changeSaid(fresh).first).not.toContain(RULE_TEXTS_NOT_KNOWN);
    expect(ruleTextsUnknown(fresh)).toBe(false);
    // Two create_content ops on an existing rule still warn TWO_TEXTS even when old is missing.
    const two = change([
      op("create_content", [rule], { body: inline("One") }),
      op("create_content", [rule], { body: inline("Two") }),
    ]);
    expect(changeSaid(two).first).toContain(TWO_TEXTS);
  });

  it("2: disambiguates when parent folders quote alike or titles differ only by NFC/NFD", () => {
    const merge = (into: WireNameVm, gone: WireNameVm) =>
      sentences(
        change([
          op("merge_nodes", [into, gone], {
            absorbed: [{ id: gone.id }],
            edges: [],
            target_revision: "1",
          }),
        ]),
      )[0];
    // Folders "Home”" and "Home’" both quote to "Home’", so toldApart falls back to ids.
    const alike = merge(
      name("Notes", "Collection", { id: "id-a", folder: "Home”" }),
      name("Notes", "Collection", { id: "id-b", folder: "Home’" }),
    );
    expect(alike).toContain("“id-a”");
    expect(alike).toContain("“id-b”");
    // Folders "Home\n1" and "Home↵1" also quote alike.
    const lineAlike = merge(
      name("Notes", "Collection", { id: "id-c", folder: "Home\n1" }),
      name("Notes", "Collection", { id: "id-d", folder: "Home↵1" }),
    );
    expect(lineAlike).toContain("“id-c”");
    expect(lineAlike).toContain("“id-d”");
    // NFD "Cafe\u0301" vs NFC "Café" collide under NFC normalization and are told apart.
    const nfc = merge(
      name("Cafe\u0301", "Collection", { id: "id-nfd", folder: "Home" }),
      name("Café", "Collection", { id: "id-nfc", folder: "Archive" }),
    );
    expect(nfc).toContain("(in “Home”)");
    expect(nfc).toContain("(in “Archive”)");
    // Repeated ASCII spaces collapse visually in HTML and collide in toldApart (both titles and parent folders).
    const spaces = merge(
      name("My Notes", "Collection", { id: "id-sp1", folder: "Home" }),
      name("My  Notes", "Collection", { id: "id-sp2", folder: "Decoy" }),
    );
    expect(spaces).toContain("(in “Home”)");
    expect(spaces).toContain("(in “Decoy”)");
    const spaceParents = merge(
      name("Notes", "Collection", { id: "id-fp1", folder: "My Notes" }),
      name("Notes", "Collection", { id: "id-fp2", folder: "My  Notes" }),
    );
    expect(spaceParents).toContain("“id-fp1”");
    expect(spaceParents).toContain("“id-fp2”");
    // Redundant emoji variation selector (\uFE0F) visually matches the bare emoji and collides in toldApart.
    const emojiVs = merge(
      name("📝 Notes", "Collection", { id: "id-e1", folder: "Home" }),
      name("📝\uFE0F Notes", "Collection", { id: "id-e2", folder: "Decoy" }),
    );
    expect(emojiVs).toContain("(in “Home”)");
    expect(emojiVs).toContain("(in “Decoy”)");
  });

  it("6: moving or deleting a folder with both own and parent rules warns", () => {
    const fileOps = (kind: string, rules: "own" | "above" | "both" | "none") =>
      changeSaid(
        change(
          [
            op(
              kind,
              [name("Projects", "dir", { rules }), name("Archive", "dir", { rules: "none" })],
              { name: "Projects" },
            ),
          ],
          { module: "files" },
        ),
      ).first;
    expect(fileOps("move", "both")).toContain(MOVES_RULES);
    expect(fileOps("delete", "both")).toContain(ENDS_RULES);
  });

  it("7: unarchiving a folder with active rules warns that rules count again", () => {
    expect(
      changeSaid(change([op("unarchive_node", [name("Home", "Collection", { rules: "own" })])]))
        .first,
    ).toEqual([STARTS_RULES]);
    expect(
      changeSaid(change([op("unarchive_node", [name("Home", "Collection", { rules: "both" })])]))
        .first,
    ).toEqual([STARTS_RULES]);
    expect(
      changeSaid(change([op("unarchive_node", [name("Home", "Collection", { rules: "above" })])]))
        .first,
    ).toEqual([]);
  });
});
