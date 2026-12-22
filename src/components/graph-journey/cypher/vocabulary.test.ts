/** Several drives' names as one list, each name once, as every drive that has it reads it. */
import { describe, expect, it, vi } from "vitest";
import type { GraphVocabularyOutput, GraphVocabularyPropertyVm } from "@/lib/core/gen/operations";
import { type DriveNames, oneVocabulary } from "./vocabulary";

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
    expect(a.read).toHaveBeenCalledWith(
      "CALL db.propertyKeys() YIELD propertyKey RETURN propertyKey",
    );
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

  it("keeps a node's `type` short though a relation's key that ends so is whole", async () => {
    const both = {
      properties: [property("type"), property("`okf:type`", { kinds: [], relations: ["ties"] })],
    };
    const [a, b] = [drive(both), drive(both)];
    const all = await oneVocabulary([a, b]);
    expect(all.properties.map(({ key }) => key)).toEqual(["type", "`okf:type`"]);
    expect(a.read).not.toHaveBeenCalled();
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
