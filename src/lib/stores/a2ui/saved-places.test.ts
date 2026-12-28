import { beforeEach, describe, expect, it, vi } from "vitest";

const drives = vi.hoisted(() => ({
  shell: null as null | { filesReadonlyRoots: () => Promise<unknown> },
}));
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  filesReadonlyRoots: () => drives.shell?.filesReadonlyRoots() ?? Promise.resolve([]),
}));

import { readCookies, writeCookie } from "@/components/ui/cookie-writer";
import { createMemoryDrive, type MemoryDomain } from "@/lib/stores/a2ui/memory-drive";
import {
  askedAtTheSave,
  askedPlace,
  originSentence,
  placeKey,
  readersSentence,
  readPlaces,
  rememberPlace,
  savePlaces,
} from "@/lib/stores/a2ui/saved-places";

const OWN: MemoryDomain = {
  name: "harbor",
  displayName: "Harbor",
  kind: "personal",
  readers: ["Wren"],
  saidOutside: true,
};
const GROUP: MemoryDomain = {
  name: "marshwatch",
  displayName: "Marsh watch",
  kind: "group",
  readers: ["Wren", "Teal", "Sedge", "Rail", "Plover"],
  saidOutside: true,
};

function over(...domains: MemoryDomain[]) {
  const drive = createMemoryDrive(domains);
  drives.shell = drive.shell;
  return drive;
}

beforeEach(() => writeCookie("keeper_a2ui_save_place=; path=/; max-age=0"));

describe("the drives a panel may be saved to (D-125)", () => {
  it("are those whose server said so, the person's own first", async () => {
    const { client } = over(GROUP, OWN);
    const { places, why } = await savePlaces(client);
    expect(why).toBeNull();
    expect(places.map(({ label, own }) => [label, own])).toEqual([
      ["Harbor", true],
      ["Marsh watch", false],
    ]);
  });

  it("are none where the server is silent, though the drive is there", async () => {
    const { client } = over({ ...OWN, saidOutside: undefined }, { ...GROUP, saidOutside: false });
    expect(await savePlaces(client)).toEqual({ places: [], why: "old_server" });
  });

  it.each([
    ["offline", "unreachable"],
    ["reading", "reading"],
    ["notConnected", "not_connected"],
    ["removed", "not_connected"],
  ] as const)("are none while the server is %s, whatever it said another time", async (state, why) => {
    const drive = over(OWN);
    drive.setState(state);
    expect(await savePlaces(drive.client)).toEqual({ places: [], why });
  });

  it("are none where the person may not write, or nobody can say who reads", async () => {
    expect((await savePlaces(over({ ...OWN, writable: false }).client)).why).toBe("not_writable");
    expect((await savePlaces(over({ ...OWN, readers: null }).client)).why).toBe("readers_unknown");
    expect((await savePlaces(over().client)).why).toBe("not_connected");
  });

  it("takes a personal drive somebody else reads for no own one", async () => {
    const { client } = over({ ...OWN, readers: ["Wren", "Teal"] });
    expect((await savePlaces(client)).places[0]?.own).toBe(false);
  });

  it("reads hasGraph from graphRoot", async () => {
    const { client } = over(OWN, { ...GROUP, hasGraph: false });
    const { places } = await savePlaces(client);
    expect(places.map(({ domain, hasGraph }) => [domain, hasGraph])).toEqual([
      ["harbor", true],
      ["marshwatch", false],
    ]);
  });

  it("says who reads it", async () => {
    const [own, group] = (await savePlaces(over(OWN, GROUP).client)).places;
    if (!own || !group) throw new Error("two drives");
    expect(readersSentence(own)).toBe(
      "Only you, and agents with access to Harbor, can read this file.",
    );
    expect(readersSentence(group)).toBe(
      "People and agents with access to Marsh watch can read this file. People: you, Teal, Sedge, Rail and 1 more.",
    );
    // Kept from agents, it names none.
    expect(readersSentence(own, true)).toBe("Only you can read this file.");
    expect(readersSentence(group, true)).toMatch(/^People with access to Marsh watch can read/);
  });
});

describe("what the file says of who drew the panel, as the question tells it", () => {
  const ID = "The file also says who drew this panel, and names the T3 conversation by its id.";
  const NAME = "The file also says which agent drew this panel.";
  const conversation = { told_by: "t3", t3_thread: "thread-1" } as const;
  it.each([
    ["nobody told", null, null, null],
    ["a name", { told_by: "agent", agent: "Sedge" } as const, NAME, NAME],
    ["a conversation", conversation, ID, null],
    ["both", { ...conversation, agent: "Sedge" }, ID, NAME],
    ["a name that holds the id", { ...conversation, agent: "Sedge of THREAD-1" }, ID, null],
  ])("%s", (_, origin, alone, withOthers) => {
    expect(originSentence(origin, { own: true })).toBe(alone);
    expect(originSentence(origin, { own: false })).toBe(withOthers);
  });
});

describe("the choice of this device", () => {
  it("proposes the own drive at first, and never one others read", async () => {
    const both = (await savePlaces(over(OWN, GROUP).client)).places;
    expect(await askedPlace(both)).toEqual({ why: "first", place: both[0] });
    const group = both.filter(({ own }) => !own);
    expect(await askedPlace(group)).toEqual({ why: "first", place: null });
  });

  it("stands until who reads that drive changes, and is asked again then", async () => {
    const drive = over(OWN, GROUP);
    const group = (await savePlaces(drive.client)).places[1];
    if (!group) throw new Error("the group's");
    await rememberPlace(group);
    const again = await askedPlace((await savePlaces(drive.client)).places);
    expect([again.why, again.place && placeKey(again.place)]).toEqual(["kept", placeKey(group)]);

    // The same people in another order are the same people.
    drive.setDomains([OWN, { ...GROUP, readers: ["Wren", "Rail", "Plover", "Teal", "Sedge"] }]);
    expect((await askedPlace((await savePlaces(drive.client)).places)).why).toBe("kept");

    drive.setDomains([OWN, { ...GROUP, readers: [...(GROUP.readers ?? []), "Knot"] }]);
    const changed = await askedPlace((await savePlaces(drive.client)).places);
    expect(changed).toEqual({ why: "readers_changed", place: null });
  });

  it("keeps no name of a reader", async () => {
    const group = (await savePlaces(over(GROUP).client)).places[0];
    if (!group) throw new Error("the group's");
    await rememberPlace(group);
    expect(decodeURIComponent(readCookies())).toContain("marshwatch");
    expect(readCookies().toLowerCase()).not.toMatch(/teal|sedge|plover/);
  });

  it("looks for saved states on every drive it saved to, not only the last", async () => {
    const third = { ...GROUP, name: "saltmarsh", displayName: "Salt marsh" };
    const drive = over(OWN, GROUP, third);
    const { places } = await savePlaces(drive.client);
    for (const place of places.filter(({ own }) => !own)) await rememberPlace(place);
    const names = (await readPlaces(drive.client)).map(({ domain }) => domain);
    expect(names).toEqual(["harbor", "marshwatch", "saltmarsh"]);
    expect((await askedPlace(places)).place?.domain).toBe("saltmarsh");
  });

  it("looks for saved states on the own drive and the chosen one, reached or not", async () => {
    const drive = over(OWN, GROUP);
    const names = async () => (await readPlaces(drive.client)).map(({ domain }) => domain);
    expect(await names()).toEqual(["harbor"]);
    const group = (await savePlaces(drive.client)).places[1];
    if (!group) throw new Error("the group's");
    await rememberPlace(group);
    drive.setState("offline");
    expect(await names()).toEqual(["harbor", "marshwatch"]);
  });
});

describe("the drive as the save is pressed", () => {
  const shownGroup = async (drive: ReturnType<typeof over>) => {
    const group = (await savePlaces(drive.client)).places.find(({ own }) => !own);
    if (!group) throw new Error("the group's");
    return group;
  };

  it("is taken where nothing changed since it was shown", async () => {
    const drive = over(OWN, GROUP);
    const shown = await shownGroup(drive);
    expect(await askedAtTheSave(drive.client, shown)).toEqual({ same: shown });
  });

  it("is asked for anew where others read it now", async () => {
    const drive = over(OWN, GROUP);
    const shown = await shownGroup(drive);
    drive.setDomains([OWN, { ...GROUP, readers: [...(GROUP.readers ?? []), "Knot"] }]);
    const anew = await askedAtTheSave(drive.client, shown);
    expect(anew).toMatchObject({ question: { why: "readers_differ", place: null } });
  });

  it("is asked for anew where the own one is no longer the person's alone", async () => {
    const drive = over(OWN);
    const own = (await savePlaces(drive.client)).places[0];
    if (!own) throw new Error("the own one");
    drive.setDomains([{ ...OWN, readers: ["Wren", "Teal"] }]);
    expect(await askedAtTheSave(drive.client, own)).toMatchObject({
      question: { why: "readers_differ" },
    });
  });

  it("is asked for anew where it became a group's, though nobody else is in it yet", async () => {
    const drive = over(OWN);
    const own = (await savePlaces(drive.client)).places[0];
    if (!own) throw new Error("the own one");
    drive.setDomains([{ ...OWN, kind: "group" }]);
    expect(await askedAtTheSave(drive.client, own)).toMatchObject({
      question: { why: "not_own", place: null },
    });
    // The other way round nothing in the file is for fewer than were shown.
    const group = (await savePlaces(drive.client)).places[0];
    if (!group) throw new Error("the group's");
    drive.setDomains([OWN]);
    expect(await askedAtTheSave(drive.client, group)).toMatchObject({ same: { own: true } });
  });

  it.each([
    ["its server's yes is gone", [{ ...GROUP, saidOutside: undefined }], "old_server"],
    ["it is not on this device any more", [], "not_connected"],
    ["another drive is still there", [OWN], undefined],
  ] as const)("is asked for anew where %s", async (_, domains, none) => {
    const drive = over(OWN, GROUP);
    const shown = await shownGroup(drive);
    drive.setDomains(domains);
    const anew = await askedAtTheSave(drive.client, shown);
    expect(anew).toEqual({
      places: expect.any(Array),
      question: { why: "gone", place: null, ...(none && { none }) },
    });
  });

  it.each([
    ["gained a graph", false, true],
    ["lost its graph", true, false],
  ] as const)("is asked for anew where the drive %s meanwhile", async (_, before, after) => {
    const drive = over({ ...GROUP, hasGraph: before });
    const shown = await shownGroup(drive);
    drive.setDomains([{ ...GROUP, hasGraph: after }]);
    const anew = await askedAtTheSave(drive.client, shown);
    expect(anew).toEqual({
      places: expect.any(Array),
      question: { why: "graph_changed", place: null },
    });
  });
});
