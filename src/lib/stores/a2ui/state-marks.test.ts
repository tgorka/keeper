import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  changeBetween,
  forgetMarksForTest,
  marksHeld,
  marksOf,
  Pieces,
  type StateMarks,
} from "@/lib/stores/a2ui/state-marks";

type Bag = Record<string, unknown>;
const ROOT = { id: "root", component: "Column", children: ["a"] };
const file = (state: Bag, components: unknown[] = [ROOT], more: Bag = {}) => ({
  format: 1,
  catalog_id: "keeper:a2ui/v1",
  components,
  state,
  ...more,
});
const marks = async (saved: unknown): Promise<StateMarks> => {
  const found = await marksOf(saved);
  if (found === null) throw new Error("no saved state");
  return found;
};
const between = async (was: unknown, now: unknown) =>
  changeBetween(await marks(was), await marks(now));
const values = async (was: Bag, now: Bag) => (await between(file(was), file(now))).values;

/** `keeper-a2ui`'s `Differences::compare`, written once more in the plainest way. */
function counted(was: unknown, now: unknown): number {
  const bag = (one: unknown): one is Bag =>
    typeof one === "object" && one !== null && !Array.isArray(one);
  const each = (one: unknown): number => {
    const held = bag(one) ? Object.values(one) : Array.isArray(one) ? one : [];
    return held.length === 0 ? 1 : held.reduce<number>((sum, value) => sum + each(value), 0);
  };
  const pairs = (names: Iterable<string>, a: Bag, b: Bag) =>
    [...names].reduce(
      (sum, name) =>
        sum +
        (!(name in a) ? each(b[name]) : !(name in b) ? each(a[name]) : counted(a[name], b[name])),
      0,
    );
  if (bag(was) && bag(now)) {
    return pairs(new Set([...Object.keys(was), ...Object.keys(now)]), was, now);
  }
  if (Array.isArray(was) && Array.isArray(now)) {
    const names = Array.from({ length: Math.max(was.length, now.length) }, (_, at) => String(at));
    return pairs(names, { ...was } as Bag, { ...now } as Bag);
  }
  return JSON.stringify(was) === JSON.stringify(now) ? 0 : 1;
}

beforeEach(forgetMarksForTest);

describe("what changed between two saved states (D-125)", () => {
  it("counts as Rust's a_check_says_what_differs_now does", async () => {
    const was = { title: "Ferry", seats: { "a/b": 2, free: [1, 2, 3] }, gone: { x: 1, y: {} } };
    const now = { title: "Ferry", seats: { "a/b": "two", free: [1, 2] }, come: [true, {}] };
    expect(await values(was, now)).toBe(6);
    expect(await values(was, was)).toBe(0);
  });

  it.each([
    ["the order of names", { a: 1, b: { c: 2, d: 3 } }, { b: { d: 3, c: 2 }, a: 1 }, 0],
    ["a text and a number that look alike", { a: 1 }, { a: "1" }, 1],
    ["nothing and a text of that name", { a: [null] }, { a: ["null"] }, 1],
    ["two values that changed places", { a: 1, b: 2 }, { a: 2, b: 1 }, 2],
    ["two places of a list", { a: ["x", "y"] }, { a: ["y", "x"] }, 2],
    ["an empty list and an empty object", { a: [] }, { a: {} }, 1],
    ["an empty object that got two values", { a: {} }, { a: { b: 1, c: 2 } }, 2],
    ["an object that became a text", { a: { b: 1, c: 2 } }, { a: "b" }, 1],
    ["a name that moved to another object", { a: { b: 1 }, c: {} }, { a: {}, c: { b: 1 } }, 2],
    [
      "a longer list",
      { a: [{ n: 1, m: 2 }] },
      {
        a: [
          { n: 1, m: 2 },
          { n: 3, m: 4 },
        ],
      },
      2,
    ],
  ])("%s", async (_, was, now, count) => {
    expect(await values(was, now)).toBe(count);
    expect(await values(now, was)).toBe(count);
  });

  it("counts any two states as Rust's rule does", async () => {
    let seed = 7;
    const random = (below: number) => {
      seed = (Math.imul(seed, 1_103_515_245) + 12_345) >>> 0;
      return (seed >>> 8) % below;
    };
    const any = (depth: number): unknown => {
      const kind = random(depth === 0 ? 4 : 7);
      if (kind < 2) return random(3);
      if (kind === 2) return ["", "a", "1"][random(3)];
      if (kind === 3) return [true, null, [], {}][random(4)];
      const held = Array.from({ length: random(4) }, () => any(depth - 1));
      if (kind === 4) return held;
      return Object.fromEntries(held.map((one) => ["abcde"[random(5)], one]));
    };
    const bag = () => ({ x: any(4), y: any(3), z: any(2) });
    for (let round = 0; round < 400; round += 1) {
      const [was, now] = [bag(), bag()];
      expect(await values(was, now), JSON.stringify([was, now])).toBe(counted(was, now));
    }
  });

  it("tells a change of the drawing from one of the values, and says nothing of what was typed", async () => {
    const other = { ...ROOT, children: ["b"] };
    expect(await between(file({ a: 1 }), file({ a: 1 }, [other]))).toEqual({
      values: 0,
      drawing: true,
    });
    const catalog = { catalog_id: "keeper:graph/v1" };
    expect((await between(file({ a: 1 }), file({ a: 1 }, [ROOT], catalog))).drawing).toBe(true);
    const typed = { typed: { "/draft/note": "x" }, title: "Another", saved_at_ms: 9 };
    expect(await between(file({ a: 1 }), file({ a: 1 }, [ROOT], typed))).toEqual({
      values: 0,
      drawing: false,
    });
  });

  it("does not say of a number it cannot hold exactly that nothing changed", async () => {
    // To a window they are the same number.
    const [was, now] = ['{"id":12345678901234567}', '{"id":12345678901234568}'].map((text) => {
      return file(JSON.parse(text) as Bag);
    });
    expect(was).toEqual(now);
    expect([await marksOf(was), await marksOf(now)]).toEqual([null, null]);
    expect(await values({ id: 9_007_199_254_740_991, x: 1.5e-7 }, { id: 2, x: 1.5e-7 })).toBe(1);
  });

  it("does not call two numbers the same that both became infinite", async () => {
    const [was, now] = ['{"n":1e400}', '{"n":1e500}'].map((text) => file(JSON.parse(text) as Bag));
    expect([await marksOf(was), await marksOf(now)]).toEqual([null, null]);
  });

  it("lets the window go on while it closes what is nested as well as while it opens it", async () => {
    const deep = 100_001;
    let nested: unknown = 1;
    for (let at = 0; at < deep; at += 1) nested = [nested];
    const pieces = new Pieces();
    const pause = vi.spyOn(pieces, "pause").mockResolvedValue();
    await marksOf(file({ nested }), pieces);
    // Once in, once out.
    expect(pause.mock.calls.length).toBeGreaterThan((2 * deep) / 512 - 2);
    expect(pause.mock.calls.length).toBeLessThan((2 * deep) / 512 + 10);
  });

  it("knows what is no saved state", async () => {
    for (const none of [null, "text", [], {}, { state: {} }, { components: [], state: [] }]) {
      expect(await marksOf(none)).toBeNull();
    }
  });
});

describe("what was read", () => {
  it("is read once, and again only where reading failed", async () => {
    const read = vi.fn(async () => marksOf(file({ a: 1 })));
    const [one, two] = await Promise.all([marksHeld("a", read), marksHeld("a", read)]);
    expect([read.mock.calls.length, one === two]).toEqual([1, true]);
    const fails = vi.fn(async () => Promise.reject(new Error("offline")));
    await expect(marksHeld("b", fails)).rejects.toThrow("offline");
    await marksHeld("b", read);
    expect(read).toHaveBeenCalledTimes(2);
  });
});
