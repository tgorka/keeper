/** What became of a delete that nobody answered: the server's history is asked, until it says so. */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import { ASK_AFTER_MS, owe, owedOf, owedStore } from "./owed-deletes";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  frontendErrorReport: vi.fn(async () => undefined),
}));

const SENT = { server: "https://hq.example", domain: "alpha", entry: { id: "e-2", revision: "3" } };
const op = (operation: string, before_revision: string | null, entity_id = "e-2") => ({
  event: {},
  ops: [{ entity_id, operation, before_revision }],
});
const asked: unknown[] = [];
let history: (after: string) => unknown;
const settled = vi.fn();
const owed = () => owedOf("alpha", SENT.entry);
const later = () => vi.advanceTimersByTimeAsync(ASK_AFTER_MS);

beforeEach(() => {
  vi.useFakeTimers();
  asked.length = 0;
  settled.mockClear();
  owedStore.setState({}, true);
  resetCoreClientForTest({
    call: async (operation: string, input: { after: string }) => {
      asked.push([operation, input]);
      return history(input.after);
    },
  } as unknown as CoreClient);
});
afterEach(() => {
  vi.useRealTimers();
  resetCoreClientForTest();
});

describe("a delete that was sent", () => {
  it("is owed at once, and only for the version it was sent of", () => {
    owe(SENT, "asked", settled);
    expect(owed()).toBe("asked");
    expect(owedOf("alpha", { id: "e-2", revision: "4" })).toBeNull();
    expect(owedOf("beta", SENT.entry)).toBeNull();
    owe(SENT, "deleted", settled);
    expect(owed()).toBe("deleted");
    owe(SENT, null, settled);
    expect(owed()).toBeNull();
  });

  it("was done where the history has it, and is told so", async () => {
    history = () => ({
      events: [
        op("create", null),
        op("replace", "1"),
        op("delete", "3", "another"),
        op("delete", "3"),
      ],
      scanned_through: "9",
    });
    owe(SENT, "asked", settled);
    await vi.advanceTimersByTimeAsync(ASK_AFTER_MS - 1);
    expect(asked).toEqual([]);
    await later();
    expect(asked).toEqual([
      [
        "files.history",
        {
          target: { server: "https://hq.example", domain: "alpha" },
          entity: "e-2",
          after: "0",
          limit: 100,
        },
      ],
    ]);
    expect(owed()).toBe("deleted");
    expect(settled).toHaveBeenCalledOnce();
  });

  it.each([
    ["nothing came after the version", [op("create", null), op("replace", "2")]],
    ["something else came after it", [op("replace", "3"), op("delete", "4")]],
  ])("was not done where %s, and the file is a version again", async (_, events) => {
    history = () => ({ events, scanned_through: "9" });
    owe(SENT, "asked", settled);
    await later();
    expect(owed()).toBeNull();
    expect(settled).toHaveBeenCalledOnce();
  });

  it("is asked for again and again while the server is away, and through all pages", async () => {
    history = () => {
      throw { code: "UNAVAILABLE", reason: "offline", message: "", retryable: true };
    };
    owe(SENT, "asked", settled);
    await later();
    await later();
    expect(asked).toHaveLength(2);
    expect(owed()).toBe("asked");
    const many = Array.from({ length: 100 }, () => op("move", "1"));
    history = (after) =>
      after === "0"
        ? { events: many, scanned_through: "100" }
        : { events: [op("delete", "3")], scanned_through: "120" };
    await later();
    expect(owed()).toBe("deleted");
    await later();
    expect(asked).toHaveLength(4);
  });

  it("is not asked for once it was answered", async () => {
    owe(SENT, "asked", settled);
    owe(SENT, "deleted", settled);
    await later();
    expect(asked).toEqual([]);
    expect(settled).not.toHaveBeenCalled();
  });
});
