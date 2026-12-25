/**
 * The window's hold of what keeper keeps of the map: when it reads, what it shows while a change is
 * on its way, and what it does not trust. Rust is a stand-in here that answers when the test says so;
 * the rules of a change are proved there (`keeper_settings::journey_places`).
 */
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Pin, PlacesChange } from "@/components/graph-journey/places/contract";
import { NO_QUESTION } from "@/components/graph-journey/search-question";
import type { JourneyPlacesVm } from "@/lib/ipc/gen/JourneyPlacesVm";

vi.mock("@/lib/ipc/client", () => ({
  journeyPlacesGet: vi.fn(),
  journeyPlacesChange: vi.fn(),
  journeyPlacesWatch: vi.fn(),
  frontendErrorReport: vi.fn(() => Promise.resolve()),
}));

import {
  frontendErrorReport,
  journeyPlacesChange,
  journeyPlacesGet,
  journeyPlacesWatch,
} from "@/lib/ipc/client";
import { applied, keepPlaces } from "./kept";

const FIRST: JourneyPlacesVm = {
  pins: [{ kind: "place", id: "recordings" }, { kind: "place", id: "messages" }, null, null, null],
  searches: [],
  seen: {},
};
const search = (id: string, question: unknown = { ...NO_QUESTION, text: id }) => ({
  id,
  name: id,
  question,
  savedAtMs: 1,
  known: null,
});
const pin = (slot: number, id: string): PlacesChange => ({
  kind: "pin",
  slot,
  pin: { kind: "place", id },
});

/** Another window's change, as Rust says it. */
let said: () => void = () => {};

function settle(): Promise<void> {
  return new Promise((done) => setTimeout(done, 0));
}

/** An answer the test gives when it chooses. */
function owed<T>() {
  let give: (value: T) => void = () => {};
  let refuse: (error: unknown) => void = () => {};
  const promise = new Promise<T>((done, fail) => {
    give = done;
    refuse = fail;
  });
  return { promise, give, refuse };
}

beforeEach(() => {
  vi.resetAllMocks();
  vi.mocked(frontendErrorReport).mockResolvedValue(undefined);
  vi.mocked(journeyPlacesGet).mockResolvedValue(FIRST);
  vi.mocked(journeyPlacesWatch).mockImplementation(async (changed) => {
    said = changed;
  });
});

describe("what the window reads", () => {
  it("reads once when somebody first looks, and again when keeper says it changed", async () => {
    const { doc } = keepPlaces();
    expect(doc.get()).toBeNull();
    expect(journeyPlacesGet).not.toHaveBeenCalled();
    const changed = vi.fn();
    doc.subscribe(changed);
    doc.subscribe(() => {});
    await settle();
    expect(journeyPlacesGet).toHaveBeenCalledTimes(1);
    expect(doc.get()?.pins).toEqual(FIRST.pins);
    expect(changed).toHaveBeenCalledTimes(1);

    const before = doc.get();
    said();
    await settle();
    expect(doc.get(), "the same words are the same value").toBe(before);
    expect(changed).toHaveBeenCalledTimes(1);

    vi.mocked(journeyPlacesGet).mockResolvedValue({ ...FIRST, seen: { "job:7": 5 } });
    said();
    said();
    await settle();
    expect(journeyPlacesGet).toHaveBeenCalledTimes(3);
    expect(doc.get()?.seen).toEqual({ "job:7": 5 });
  });

  it("keeps the last good document when a read fails or does not read", async () => {
    const { doc } = keepPlaces();
    vi.mocked(journeyPlacesGet).mockRejectedValueOnce({ code: "internal", message: "locked" });
    doc.subscribe(() => {});
    await settle();
    expect(doc.get()).toBeNull();
    expect(frontendErrorReport).toHaveBeenCalledTimes(1);
    // Whoever looks next asks again.
    doc.subscribe(() => {});
    await settle();
    const good = doc.get();
    expect(good?.pins).toEqual(FIRST.pins);

    vi.mocked(journeyPlacesGet).mockRejectedValueOnce(new Error("gone"));
    said();
    await settle();
    expect(doc.get()).toBe(good);
    vi.mocked(journeyPlacesGet).mockResolvedValueOnce(null as unknown as JourneyPlacesVm);
    said();
    await settle();
    expect(doc.get()).toBe(good);
  });

  it("leaves out a search whose question cannot be asked, and nothing else", async () => {
    const { tags: _, ...without } = NO_QUESTION;
    vi.mocked(journeyPlacesGet).mockResolvedValue({
      ...FIRST,
      searches: [
        search("whole", {
          ...NO_QUESTION,
          drives: ["a"],
          under: { id: "x", title: "X" },
          kind: "Resource",
          priorities: ["high"],
        }),
        search("short", without),
        search("how", { ...NO_QUESTION, how: "toString" }),
        search("placed", { ...NO_QUESTION, under: { id: "x", title: "X", drives: ["a"] } }),
        search("under", { ...NO_QUESTION, under: { id: "x" } }),
        search("nowhere", { ...NO_QUESTION, under: { id: "x", title: "X", drives: "a" } }),
        search("tags", { ...NO_QUESTION, tags: [7] }),
        search("nothing", null),
        search("last"),
      ],
    });
    const { doc } = keepPlaces();
    doc.subscribe(() => {});
    await settle();
    expect(doc.get()?.searches.map(({ id }) => id)).toEqual(["whole", "placed", "last"]);
    expect(doc.get()?.pins).toEqual(FIRST.pins);
  });
});

describe("what the window changes", () => {
  it("shows a change at once and takes it back when keeper refuses it", async () => {
    const { doc, change } = keepPlaces();
    doc.subscribe(() => {});
    await settle();
    const answer = owed<JourneyPlacesVm>();
    vi.mocked(journeyPlacesChange).mockReturnValueOnce(answer.promise);
    const asked = change(pin(4, "sync"));
    expect(doc.get()?.pins[4]).toEqual({ kind: "place", id: "sync" });
    const refusal = { code: "internal", message: "There is room for five flags." };
    answer.refuse(refusal);
    await expect(asked).rejects.toBe(refusal);
    expect(doc.get()?.pins).toEqual(FIRST.pins);
  });

  it("keeps both of two changes, whatever comes between them", async () => {
    // Rust, with another window beside this one: each call reads what is kept when it runs.
    let kept = FIRST;
    vi.mocked(journeyPlacesGet).mockImplementation(async () => {
      await settle();
      return kept;
    });
    vi.mocked(journeyPlacesChange).mockImplementation(async (change) => {
      kept = applied(kept as never, change as PlacesChange) as JourneyPlacesVm;
      await settle();
      said();
      return kept;
    });
    const { doc, change } = keepPlaces();
    const seen: (string | null)[] = [];
    doc.subscribe(() => {
      const at = doc.get()?.pins[4];
      seen.push(at?.kind === "place" ? at.id : null);
    });
    await settle();
    await settle();
    const both = Promise.all([change(pin(4, "sync")), change(pin(2, "activity"))]);
    // The other window's, while ours are on their way.
    kept = { ...kept, seen: { "job:7": 5 } };
    said();
    await both;
    await settle();
    await settle();
    expect(doc.get()).toMatchObject({
      ...FIRST,
      pins: [
        FIRST.pins[0],
        FIRST.pins[1],
        { kind: "place", id: "activity" },
        null,
        { kind: "place", id: "sync" },
      ],
      seen: { "job:7": 5 },
    });
    expect(seen.slice(seen.indexOf("sync")), "once up, never down again").not.toContain(null);
  });

  it("makes a change as Rust does", () => {
    const doc = {
      pins: [
        { kind: "node" as const, link: "keeper://d/a/node/n", title: "Plan", folder: false },
        { kind: "search" as const, id: "one" },
        null,
        null,
        null,
      ],
      searches: [search("one"), search("two")].map((one) => ({ ...one, question: NO_QUESTION })),
      seen: {},
    };
    // Renamed since, it is the same place: one flag, moved.
    const renamed = { ...doc.pins[0], title: "Harbor plan" } as (typeof doc.pins)[0] & object;
    const moved = applied(doc, { kind: "pin", slot: 3, pin: renamed });
    expect(moved.pins).toEqual([null, doc.pins[1], null, renamed, null]);
    expect(applied(doc, pin(5, "sync")).pins, "no sixth, not even for a moment").toEqual(doc.pins);
    const looked = { ...doc.searches[0], known: ["keeper://d/a/node/n"] };
    expect(applied(doc, { kind: "keepSearch", search: looked }).searches).toEqual([
      looked,
      doc.searches[1],
    ]);
    const forgot = applied(doc, { kind: "forgetSearch", id: "one" });
    expect(forgot.pins[1]).toBeNull();
    expect(forgot.searches.map(({ id }) => id)).toEqual(["two"]);
  });

  it("keeps what loses its flag, gives a flag to what had none, and pins nothing twice", () => {
    const doc = { ...FIRST, searches: [], seen: {} } as Parameters<typeof applied>[0];
    const sync: Pin = { kind: "place", id: "sync" };
    const steps: [PlacesChange, (string | null)[], string[]][] = [
      [pin(0, "sync"), ["sync", "messages", null, null, null], ["recordings"]],
      [{ kind: "pinMore", pin: sync }, ["sync", "messages", null, null, null], ["recordings"]],
      [{ kind: "lower", slot: 0 }, [null, "messages", null, null, null], ["recordings", "sync"]],
      [{ kind: "lower", slot: 0 }, [null, "messages", null, null, null], ["recordings", "sync"]],
      [pin(4, "recordings"), [null, "messages", null, null, "recordings"], ["sync"]],
      [{ kind: "unpinMore", pin: sync }, [null, "messages", null, null, "recordings"], []],
    ];
    let now = doc;
    const idOf = (one: Pin | null) => (one !== null && "id" in one ? one.id : null);
    for (const [change, flags, more] of steps) {
      now = applied(now, change);
      expect(now.pins.map(idOf), JSON.stringify(change)).toEqual(flags);
      expect((now.more ?? []).map(idOf), JSON.stringify(change)).toEqual(more);
    }
  });

  it("has a command for everything saved and for nothing else, made once", () => {
    const link = "keeper://d/a/node/n";
    const file = (title: string): Pin => ({ kind: "node", link, title, folder: false });
    const doc = { ...FIRST, searches: [], seen: {} } as Parameters<typeof applied>[0];
    const pinned = applied(doc, { kind: "pinMore", pin: file("Harbor plan.pdf") });
    expect(pinned.commands).toEqual({
      "place:recordings": "recordings",
      "place:messages": "messages",
      [`node:${link}`]: "harbor-plan",
    });
    const kept = { ...search("s"), name: "Harbor plan", question: NO_QUESTION };
    const both = applied(pinned, { kind: "keepSearch", search: kept });
    expect(both.commands?.["search:s"]).toBe("harbor-plan-2");
    // E02-REQ-10: letters without accents, and a number for the second of a name.
    const turtle = {
      kind: "node",
      link: `${link}2`,
      title: "Żółw & plan 2026",
      folder: true,
    } as const;
    const made = applied(applied(doc, { kind: "pinMore", pin: turtle }), {
      kind: "keepSearch",
      search: { ...kept, name: turtle.title },
    });
    expect(made.commands).toMatchObject({
      [`node:${turtle.link}`]: "zolw-plan-2026",
      "search:s": "zolw-plan-2026-2",
    });
    const renamed = applied(both, { kind: "pinMore", pin: file("Quay plan.pdf") });
    expect(renamed.commands).toEqual(both.commands);
    const gone = applied(renamed, { kind: "unpinMore", pin: file("") });
    expect(gone.commands?.[`node:${link}`]).toBeUndefined();
    expect(gone.commands?.["search:s"]).toBe("harbor-plan-2");
    const named = applied(gone, { kind: "command", of: "search:s", name: " /Quay " });
    expect(named.commands?.["search:s"]).toBe("quay");
    const again = applied(named, { kind: "command", of: "search:s", name: "" });
    expect(again.commands?.["search:s"]).toBe("harbor-plan");
  });
});
