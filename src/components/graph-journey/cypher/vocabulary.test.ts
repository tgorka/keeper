/** Several drives' names as one list, each name once, as every drive that has it reads it. */
import { describe, expect, it, vi } from "vitest";
import type { GraphVocabularyOutput, GraphVocabularyPropertyVm } from "@/lib/core/gen/operations";
import { called, type DriveNames, oneVocabulary } from "./vocabulary";

const named = (name: string, count = 1) => ({
  name,
  label: name.replace(/`|^[^:]*:/g, ""),
  count,
});
const property = (
  key: string,
  part: Partial<GraphVocabularyPropertyVm> = {},
): GraphVocabularyPropertyVm => ({
  key,
  label: key,
  kinds: ["Resource"],
  relations: [],
  value: "text",
  count: 1,
  samples: [],
  ...part,
});

/** A drive with these names, which says `whole` when it is asked what they are in full. */
function drive(names: Partial<GraphVocabularyOutput>, whole: string[] = []) {
  const read = vi.fn(async (_: string): Promise<readonly string[]> => whole);
  const output: GraphVocabularyOutput = {
    ok: true,
    domain: "d",
    revision: "1",
    kinds: [],
    relations: [],
    joins: [],
    properties: [],
    tags: [],
    functions: [],
    ...names,
  };
  return { names: output, read } satisfies DriveNames;
}

describe("a name as it is written", () => {
  it("is the one that is so, else the ones that end so, as a query reads it", () => {
    const names = ["okf:status", "title", "mail:source", "okf:source", "a:b:c", "b:c"];
    expect(called("status", names)).toEqual(["okf:status"]);
    expect(called(" STATUS ", names)).toEqual(["okf:status"]);
    expect(called("`okf:status`", names)).toEqual(["okf:status"]);
    expect(called("source", names)).toEqual(["mail:source", "okf:source"]);
    expect(called("b:c", names)).toEqual(["b:c"]);
    expect(called("Title", names)).toEqual(["title"]);
    expect(called("colour", names)).toEqual([]);
  });
});

describe("one vocabulary", () => {
  it("adds up what the drives share, and asks nothing when their names agree", async () => {
    const a = drive({
      kinds: [named("Resource", 3), named("Collection", 5)],
      properties: [property("status", { count: 2, samples: ["'draft'", "'sent'"] })],
      tags: [{ text: "work", count: 1 }],
    });
    const b = drive({
      kinds: [named("Resource", 4)],
      properties: [
        property("status", { count: 3, kinds: ["Concept"], samples: ["'final'", "'draft'"] }),
      ],
      tags: [{ text: "work", count: 2 }],
    });
    const all = await oneVocabulary([a, b]);
    expect(all.kinds.map(({ name, count }) => [name, count])).toEqual([
      ["Resource", 7],
      ["Collection", 5],
    ]);
    expect(all.properties).toEqual([
      expect.objectContaining({
        key: "status",
        count: 5,
        kinds: ["Resource", "Concept"],
        samples: ["'draft'", "'sent'", "'final'"],
      }),
    ]);
    expect(all.tags).toEqual([{ text: "work", count: 3 }]);
    expect(a.read).not.toHaveBeenCalled();
    expect(b.read).not.toHaveBeenCalled();
  });

  it("offers a name whole, once, when a drive must write it whole", async () => {
    // Only `okf:status` ends so in the first; the second has two that do.
    const a = drive({ properties: [property("status", { count: 9 }), property("pages")] }, [
      "okf:status",
      "my:pages",
      "title",
    ]);
    const b = drive({
      properties: [property("`okf:status`", { count: 4 }), property("`my:status`", { count: 2 })],
    });
    const all = await oneVocabulary([a, b]);
    expect(all.properties.map(({ key, count }) => [key, count])).toEqual([
      ["`okf:status`", 13],
      ["`my:status`", 2],
      // Nothing clashes with it: it stays short.
      ["pages", 1],
    ]);
    expect(a.read).toHaveBeenCalledTimes(1);
    expect(a.read).toHaveBeenCalledWith("MATCH (n) UNWIND keys(n) AS key RETURN DISTINCT key");
    expect(b.read).not.toHaveBeenCalled();
  });

  it("writes a kind and a relation so wherever they stand: in the joins and on the properties", async () => {
    const joined = { relation: "ties", from: "Berth", to: "Resource", count: 1 };
    const a = drive(
      {
        kinds: [named("Berth")],
        relations: [named("ties")],
        joins: [joined],
        properties: [
          property("depth", { kinds: ["Berth"] }),
          property("since", { kinds: [], relations: ["ties"] }),
        ],
      },
      ["my:Berth", "my:ties"],
    );
    const b = drive({
      kinds: [named("`my:Berth`"), named("`yr:berth`")],
      relations: [named("`my:ties`"), named("`yr:ties`")],
      joins: [{ relation: "`my:ties`", from: "`my:Berth`", to: "Resource", count: 2 }],
    });
    const all = await oneVocabulary([a, b]);
    expect(all.kinds.map(({ name }) => name)).toEqual(["`my:Berth`", "`yr:berth`"]);
    expect(all.joins).toEqual([
      { relation: "`my:ties`", from: "`my:Berth`", to: "Resource", count: 3 },
    ]);
    expect(all.properties[0].kinds).toEqual(["`my:Berth`"]);
    expect(all.properties[1].relations).toEqual(["`my:ties`"]);
    expect(a.read).toHaveBeenCalledTimes(2);
  });

  it("knows one name in another case and in another Unicode form", async () => {
    const all = await oneVocabulary([
      drive({ kinds: [named("Berth", 2)], properties: [property("`Caf\u{e9}`")] }),
      drive({ kinds: [named("BERTH")], properties: [property("`Cafe\u{301}`")] }),
    ]);
    expect(all.kinds.map(({ name, count }) => [name, count])).toEqual([["Berth", 3]]);
    expect(all.properties).toHaveLength(1);
  });

  it("keeps two names apart that one drive tells apart by their case alone", async () => {
    const cased = [named("`my:Status`", 2), named("`my:status`", 3)];
    const all = await oneVocabulary([
      drive({ kinds: cased }),
      drive({ kinds: [named("status", 4)] }, ["my:status"]),
    ]);
    expect(all.kinds.map(({ name, count }) => [name, count])).toEqual([
      ["`my:status`", 7],
      ["`my:Status`", 2],
    ]);
  });

  it("asks what a name with a colon of its own is, as any other that may be short", async () => {
    const other = drive({ kinds: [named("`a:b:c`"), named("`x:b:c`")] });
    const whole = await oneVocabulary([drive({ kinds: [named("`b:c`")] }, ["a:b:c"]), other]);
    expect(whole.kinds.map(({ name }) => name)).toEqual(["`a:b:c`", "`x:b:c`"]);
    // Its drive has it so, beside one that ends so.
    const itself = drive({ kinds: [named("`b:c`")] }, ["b:c", "a:b:c"]);
    expect((await oneVocabulary([itself, other])).kinds).toHaveLength(3);
  });

  it("keeps a node's `type` short though a relation's key that ends so is whole", async () => {
    const both = {
      properties: [property("type"), property("`okf:type`", { kinds: [], relations: ["ties"] })],
    };
    const [a, b] = [drive(both), drive(both)];
    const all = await oneVocabulary([a, b]);
    expect(all.properties.map(({ key }) => key)).toEqual(["type", "`okf:type`"]);
    expect(a.read).not.toHaveBeenCalled();
  });

  it("keeps `priority` the band's name beside a drive's `keeper:priority` (D-54) without Cypher queries", async () => {
    const number = property("`keeper:priority`", { value: "number", count: 2 });
    const a = drive({ properties: [property("priority", { count: 5 }), number] });
    const b = drive({ properties: [property("priority", { count: 4 })] }, ["priority", "title"]);
    const all = await oneVocabulary([a, b]);
    expect(all.properties.map(({ key, value, count }) => [key, value, count])).toEqual([
      ["priority", "text", 9],
      ["`keeper:priority`", "number", 2],
    ]);
    expect(a.read).not.toHaveBeenCalled();
    expect(b.read).not.toHaveBeenCalled();
  });

  it("skips property disambiguation queries when resolveProperties is false", async () => {
    const a = drive({ properties: [property("status", { count: 9 })] }, ["okf:status"]);
    const b = drive({
      properties: [property("`okf:status`", { count: 4 }), property("`my:status`", { count: 2 })],
    });
    const lite = await oneVocabulary([a, b], { resolveProperties: false });
    expect(lite.properties.map(({ key }) => key)).toContain("status");
    expect(a.read).not.toHaveBeenCalled();
    expect(b.read).not.toHaveBeenCalled();
  });

  it("leaves a name short that no drive can say in full", async () => {
    const other = drive({ kinds: [named("`my:Berth`"), named("`yr:Berth`")] });
    // It has none of the two, or did not answer, or the name has no namespace.
    for (const whole of [["his:Quay"], [], ["Berth"]]) {
      const all = await oneVocabulary([drive({ kinds: [named("Berth")] }, whole), other]);
      expect(all.kinds.map(({ name }) => name)).toEqual(["Berth", "`my:Berth`", "`yr:Berth`"]);
    }
  });
});
