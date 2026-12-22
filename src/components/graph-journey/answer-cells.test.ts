/** What a cell of a query's answer is to a person, and what is copied of it (E05-REQ-16). */
import { describe, expect, it } from "vitest";
import type { GraphPlacedNodeVm } from "@/lib/core/gen/operations";
import { columnsOf, numberText, shownOf } from "./answer-cells";
import { copied } from "./answer-copy";
import type { SearchHit } from "./atlas";
import type { AnswerCell, AnswerPart } from "./use-search";

const [TG, NEURA] = ["tgdrive", "neuradrive"].map((domain) => ({
  domain,
  server: "https://hq.example",
}));

const placed = (id: string, title = id, kind = "Resource"): GraphPlacedNodeVm => ({
  node: {
    id,
    kind,
    title,
    link: `keeper://d/tgdrive/node/${id}`,
    priority: "normal",
    importance: null,
    date: null,
  },
  incoming: 0,
  file_extension: null,
  collection: null,
  path: [],
});
const cell = (part: Partial<AnswerCell>): AnswerCell => ({
  kind: "text",
  text: "",
  value: null,
  nodes: [],
  relations: [],
  hits: (part.nodes ?? []).map(({ node }) =>
    node.kind === "Tag" ? null : ({ id: node.id } as SearchHit),
  ),
  ...part,
});
const text = (value: string) => cell({ text: value, value });
const number = (value: number, said = String(value)) => cell({ kind: "number", text: said, value });
const none = cell({ kind: "null" });
const node = (one: GraphPlacedNodeVm) =>
  cell({ kind: "node", text: one.node.title, value: one.node.id, nodes: [one] });
const list = (nodes: GraphPlacedNodeVm[], ids = nodes.map(({ node }) => node.id)) =>
  cell({
    kind: "list",
    text: ids.length > nodes.length ? `in words, … (${ids.length} files)` : "in words",
    value: ids,
    nodes,
  });
/** `a → b ← c`: from `a` to `b`, and against the relation to `c`. */
const path = cell({
  kind: "path",
  text: "a → b ← c",
  value: ["a", "r1", "b", "r2", "c"],
  nodes: ["a", "b", "c"].map((id) => placed(id)),
  relations: [
    { id: "r1", relation: "okf:links_to", from: "a", to: "b" },
    { id: "r2", relation: "contains", from: "c", to: "b" },
  ],
});
const part = (columns: string[], rows: AnswerCell[][], drive = TG): AnswerPart => ({
  drive,
  columns,
  rows,
  elapsedMs: 1,
});

describe("what a cell is", () => {
  it("tells a thing, some things, a path, a number, words and nothing apart", () => {
    expect(shownOf(node(placed("a", "Harbor walk")))).toMatchObject({
      is: "thing",
      thing: { title: "Harbor walk", hit: { id: "a" } },
    });
    // A tag is a word: there is nothing to open.
    expect(shownOf(node(placed("t", "work", "Tag")))).toMatchObject({
      is: "thing",
      thing: { title: "work", hit: null },
    });
    expect(shownOf(none)).toEqual({ is: "nothing" });
    expect(shownOf(list([]))).toEqual({ is: "nothing" });
    expect(shownOf(number(212))).toEqual({ is: "number", value: 212, text: "212" });
    expect(shownOf(text("draft"))).toEqual({ is: "words", text: "draft" });
    expect(shownOf(cell({ kind: "map", text: "{a: 1}", value: { a: 1 } })).is).toBe("words");
    expect(shownOf(cell({ kind: "list", text: "1, 2", value: [1, 2] })).is).toBe("words");
  });

  it("counts a list by its value: only the first 20 nodes are drawn", () => {
    const ids = Array.from({ length: 212 }, (_, n) => `f${n}`);
    const drawn = ids.slice(0, 20).map((id) => placed(id));
    expect(shownOf(list(drawn, ids))).toMatchObject({ is: "things", more: 192 });
    expect(shownOf(list(drawn.slice(0, 7)))).toMatchObject({ is: "things", more: 0 });
    // Fewer are drawn once their row has many.
    expect(shownOf(list(drawn.slice(0, 5), ids))).toMatchObject({ is: "things", more: 207 });
    // A list that holds something else beside its nodes says it in words.
    const mixed = cell({ ...list(drawn.slice(0, 2)), text: "f0, f1, x", value: ["f0", "f1", "x"] });
    expect(shownOf(mixed).is).toBe("words");
  });

  it("goes a path step by step, each way its relation goes", () => {
    expect(shownOf(path)).toMatchObject({
      is: "path",
      more: 0,
      steps: [
        { thing: { title: "a" }, way: null },
        { thing: { title: "b" }, way: { words: "links to", forward: true } },
        { thing: { title: "c" }, way: { words: "contains", forward: false } },
      ],
    });
    const long = Array.from({ length: 67 }, (_, n) => (n % 2 === 0 ? `n${n / 2}` : `r${n}`));
    const nodes = long.filter((id) => id.startsWith("n")).slice(0, 20);
    const cut = cell({
      kind: "path",
      text: "n0 → n1 → … (34 nodes)",
      value: long,
      nodes: nodes.map((id) => placed(id)),
    });
    expect(shownOf(cut)).toMatchObject({ is: "path", more: 14 });
  });

  it("puts a column of numbers in line, with the digits it needs and no more than four", () => {
    const rows = [
      [text("a"), number(0.5), none],
      [text("b"), number(0.8333333333333334), number(3)],
    ];
    const [name, share, count] = columnsOf([part(["name", "share", "count"], rows)]);
    expect([name.numbers, share.numbers, count.numbers]).toEqual([false, true, true]);
    expect([share.decimals, count.decimals]).toEqual([4, 0]);
    expect(numberText(0.5, "0.5", 4)).toBe("0.5000");
    expect(numberText(0.8333333333333334, "0.8333333333333334", 4)).toBe("0.8333");
    // A year is no thousands, and what the digits would hide is said whole.
    expect(numberText(2026, "2026", 0)).toBe("2026");
    expect(numberText(1e-7, "1E-7", 4)).toBe("1E-7");
    expect(numberText(0, "0", 4)).toBe("0.0000");
    // Words among them, or nothing at all, and it is no column of numbers.
    expect(columnsOf([part(["x"], [[number(1)], [text("two")]])])[0].numbers).toBe(false);
    expect(columnsOf([part(["x"], [[none]])])[0].numbers).toBe(false);
  });
});

describe("copying an answer", () => {
  const rows = [
    [node(placed("a", "Winter | costs [2026]")), number(1200), text('say "ahoy", twice')],
    [node(placed("t", "work", "Tag")), none, text("two\nlines")],
  ];
  const one = [part(["file", "sum", "note"], rows)];
  const two = [...one, part(["file", "sum", "note"], [[none, number(2), text("=x")]], NEURA)];

  it("writes a Markdown table with links, its bars and breaks no part of the table", () => {
    expect(copied(one, "markdown")).toBe(
      [
        "| file | sum | note |",
        "| --- | ---: | --- |",
        '| [Winter \\| costs \\[2026\\]](keeper://d/tgdrive/node/a) | 1200 | say "ahoy", twice |',
        "| #work |  | two lines |",
        "",
      ].join("\n"),
    );
    expect(copied(two, "markdown").split("\n").slice(0, 3)).toEqual([
      "| drive | file | sum | note |",
      "| --- | --- | ---: | --- |",
      expect.stringMatching(/^\| tgdrive \| \[Winter/),
    ]);
    const along = copied([part(["path"], [[path]])], "markdown");
    expect(along).toContain(
      "| [a](keeper://d/tgdrive/node/a) → [b](keeper://d/tgdrive/node/b) ← [c](",
    );
  });

  it("writes CSV that a comma, a quote and a line break do not break", () => {
    expect(copied(one, "csv")).toBe(
      'file,sum,note\nWinter | costs [2026],1200,"say ""ahoy"", twice"\nwork,,"two\nlines"\n',
    );
    expect(copied(two, "csv")).toContain("\nneuradrive,,2,'=x\n");
    // A column of the query's own keeps its name.
    const named = two.map((one) => ({ ...one, columns: ["drive", "sum", "note"] }));
    expect(copied(named, "csv").split("\n")[0]).toBe("drive (keeper),drive,sum,note");
  });

  it("keeps a drive's text text: no mark of Markdown, and no formula of a spreadsheet", () => {
    const said = ["`a` *b* _c_ <d> ~e~", '=HYPERLINK("x")', "@a", "-1+2", "-E5"];
    const plain = ["-5", "-1E-7", "+48 (22) 123-45", "-1,200.5", "a=b"];
    const all = [
      part(
        ["said"],
        [...said, ...plain].map((one) => [text(one)]),
      ),
    ];
    expect(copied(all, "markdown")).toContain("| \\`a\\` \\*b\\* \\_c\\_ \\<d\\> \\~e\\~ |");
    expect(copied(all, "csv").trimEnd().split("\n").slice(1)).toEqual([
      said[0],
      '"\'=HYPERLINK(""x"")"',
      "'@a",
      "'-1+2",
      "'-E5",
      ...["-5", "-1E-7", "+48 (22) 123-45", '"-1,200.5"', "a=b"],
    ]);
  });

  it("writes JSON with every node, drawn or only counted, and every value as it is", () => {
    const many = list([placed("a"), placed("b")], ["a", "b"]);
    const [drive] = JSON.parse(
      copied([part(["one", "many", "way", "n"], [[rows[0][0], many, path, number(0.25)]])], "json"),
    );
    expect(drive.drive).toBe("tgdrive");
    expect(drive.rows).toEqual([
      {
        one: {
          id: "a",
          kind: "Resource",
          title: "Winter | costs [2026]",
          link: "keeper://d/tgdrive/node/a",
        },
        many: [expect.objectContaining({ title: "a" }), expect.objectContaining({ title: "b" })],
        way: {
          nodes: ["a", "b", "c"].map((id) => expect.objectContaining({ id })),
          relations: [
            { id: "r1", relation: "okf:links_to", from: "a", to: "b", words: "links to" },
            { id: "r2", relation: "contains", from: "c", to: "b", words: "contains" },
          ],
        },
        n: 0.25,
      },
    ]);
    const ids = Array.from({ length: 21 }, (_, n) => `f${n}`);
    const all = list(
      ids.slice(0, 20).map((id) => placed(id)),
      ids,
    );
    const [{ rows: long }] = JSON.parse(copied([part(["all"], [[all]])], "json"));
    expect(long[0].all).toHaveLength(21);
    expect(long[0].all[20]).toEqual({ id: "f20" });
  });
});
