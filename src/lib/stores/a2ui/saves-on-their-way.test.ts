/** Which save the next `Save state` asks about (D-125). */
import { beforeEach, describe, expect, it, vi } from "vitest";

const person = vi.hoisted(() => ({ now: "wren" as string | null }));
vi.mock("@/lib/keeperbook/session/principal", () => ({ principalNow: () => person.now }));

import type { OpenSave, SaveEnd } from "@/lib/stores/a2ui/saved-files";
import {
  followSave,
  forgetSavesForTest,
  keptInstead,
  letGoOfArrived,
  letSaveBe,
  saveOnItsWay,
  savesThatWait,
} from "@/lib/stores/a2ui/saves-on-their-way";

const open = (name: string) => ({ name }) as OpenSave;
const unknown = (name: string): SaveEnd => ({
  kind: "unknown",
  open: open(name),
  taken: false,
});
const waiting = { kind: "waiting" } as SaveEnd;
const settled = () => new Promise((resolve) => setTimeout(resolve));

beforeEach(() => {
  person.now = "wren";
  forgetSavesForTest();
});

describe("a save on its way", () => {
  it("is known while it goes on and while its end is not, and by its own panel alone", async () => {
    const save = Promise.resolve(unknown("a"));
    followSave("one", save);
    expect(saveOnItsWay("one")).toEqual({ save });
    await settled();
    expect(saveOnItsWay("one")).toEqual({ open: open("a"), kept: false });
    expect(saveOnItsWay("two")).toBeNull();
  });

  it("is over once it is known what became of it", async () => {
    const ends = [async () => waiting, async () => null, () => Promise.reject("no")];
    for (const end of ends) {
      followSave("one", end());
      await settled();
      expect(saveOnItsWay("one")).toBeNull();
    }
  });

  it("stays the one to ask about where another came to nothing, and not where that arrived", async () => {
    followSave("one", Promise.resolve(unknown("a")));
    await settled();
    followSave("one", Promise.reject("nothing was sent"));
    await settled();
    expect(saveOnItsWay("one")).toEqual({ open: open("a"), kept: false });
    followSave("one", Promise.resolve(waiting));
    await settled();
    expect(saveOnItsWay("one")).toBeNull();
  });

  it("is not marked by what somebody else keeps here", async () => {
    followSave("one", Promise.resolve(unknown("a")));
    await settled();
    person.now = "teal";
    keptInstead("one");
    person.now = "wren";
    expect(saveOnItsWay("one")).toEqual({ open: open("a"), kept: false });
  });

  it("is no wait any more once it was seen on its drive, whatever becomes of it there", async () => {
    const other = { kind: "waiting" } as SaveEnd;
    followSave("one", Promise.resolve(waiting));
    await settled();
    followSave("one", Promise.resolve(other));
    await settled();
    const [last, first] = savesThatWait("one");
    expect([last === other, first === waiting]).toEqual([true, true]);
    letGoOfArrived(first ? [first] : []);
    expect(savesThatWait("one")).toEqual([other]);
  });

  it("remembers that a state was kept on this device since, and is let go for good", async () => {
    followSave("one", Promise.resolve(unknown("a")));
    await settled();
    keptInstead("one");
    keptInstead("two");
    expect(saveOnItsWay("one")).toEqual({ open: open("a"), kept: true });
    letSaveBe("one");
    expect(saveOnItsWay("one")).toBeNull();
  });

  it("is shown to nobody but the person who saved it", async () => {
    followSave("one", Promise.resolve(waiting));
    await settled();
    followSave("one", Promise.resolve(unknown("a")));
    await settled();
    expect(savesThatWait("one")).toEqual([waiting]);
    expect(savesThatWait("two")).toEqual([]);
    person.now = "teal";
    expect(savesThatWait("one")).toEqual([]);
    expect(saveOnItsWay("one")).toBeNull();
    person.now = "wren";
    expect(saveOnItsWay("one")).toEqual({ open: open("a"), kept: false });
  });
});
