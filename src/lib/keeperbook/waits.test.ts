/** Whether anything waits on this device, asked at the start of keeper without any of Keeperbook. */
import { describe, expect, it } from "vitest";
import { somethingWaits } from "./waits";

/** A factory that has the counts, or no database at all. */
function factory(counts: Record<string, number> | null) {
  const seen = { aborted: false, closed: false };
  const open = () => {
    const request: Record<string, unknown> = {
      transaction: {
        abort: () => {
          seen.aborted = true;
        },
      },
      result: {
        close: () => {
          seen.closed = true;
        },
        transaction: () => ({
          objectStore: (name: string) => ({
            count: () => {
              const count: Record<string, unknown> = { result: counts?.[name] };
              setTimeout(() => (count.onsuccess as () => void)(), 0);
              return count;
            },
          }),
        }),
      },
    };
    setTimeout(() => {
      if (counts !== null) return (request.onsuccess as () => void)();
      (request.onupgradeneeded as () => void)();
      (request.onerror as () => void)();
    }, 0);
    return request;
  };
  return { seen, factory: { open } as unknown as IDBFactory };
}

describe("at the start of keeper", () => {
  it.each([
    ["a journal", { heads: 1, pictures: 0 }, true],
    ["a picture", { heads: 0, pictures: 2 }, true],
    ["nothing", { heads: 0, pictures: 0 }, false],
  ])("%s waits", async (_, counts, waits) => {
    const { factory: databases, seen } = factory(counts);
    expect(await somethingWaits(databases)).toBe(waits);
    // It stands in no other window's way.
    expect(seen.closed).toBe(true);
  });

  it("where Keeperbook was never used, nothing waits and nothing is made", async () => {
    const { factory: databases, seen } = factory(null);
    expect(await somethingWaits(databases)).toBe(false);
    expect(seen.aborted).toBe(true);
    expect(await somethingWaits(undefined)).toBe(false);
  });
});
