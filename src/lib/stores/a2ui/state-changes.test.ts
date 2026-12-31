import { beforeEach, describe, expect, it, vi } from "vitest";
import { pageFiles } from "@/lib/keeperbook/session/page-files";
import { createMemoryDrive, MEMORY_SERVER } from "@/lib/stores/a2ui/memory-drive";
import { type FileState, folderOf, forgetFoldersForTest } from "@/lib/stores/a2ui/saved-files";
import type { DrivePlace } from "@/lib/stores/a2ui/saved-places";
import {
  findSince,
  forgetComparedForTest,
  knownSince,
  newestFirst,
  type Since,
  sinceWords,
} from "@/lib/stores/a2ui/state-changes";
import { forgetMarksForTest } from "@/lib/stores/a2ui/state-marks";

const PLACE: DrivePlace = {
  server: MEMORY_SERVER,
  domain: "harbor",
  drive: "harbor",
  label: "Harbor",
  own: true,
  readers: [],
  writable: true,
  hasGraph: true,
};
const FOLDER = "files/panels/Birds";
const PANEL = "a".repeat(32);
let clock = 0;
/** Each of another moment, so no two files hold the same bytes. */
function saved(state: object, more: object = {}): string {
  clock += 1;
  const file = { format: 1, panel_id: PANEL, saved_at_ms: clock, catalog_id: "c" };
  return JSON.stringify({ ...file, components: [], state, ...more });
}

function begin() {
  const drive = createMemoryDrive([
    { name: "harbor", displayName: "Harbor", kind: "personal", readers: ["Wren"] },
  ]);
  const read = vi.fn(drive.shell.filesReadonlyText);
  const files = pageFiles(
    drive.client,
    { server: MEMORY_SERVER, domain: "harbor" },
    { get: drive.shell.filesReadonlyGet, text: read, bytes: async () => new ArrayBuffer(0) },
  );
  const write = (name: string, text: string) =>
    drive.write("harbor", `${FOLDER}/2026-06-18-${name}.panel.json`, text);
  const list = async () =>
    newestFirst((await folderOf(files, PLACE, PANEL, "Birds"))?.states ?? []);
  const told = async (states: readonly FileState[], wanted = () => true) => {
    const all = new Map<string, Since>();
    await findSince(
      states,
      () => files,
      (row, since) => all.set(row.id, since),
      wanted,
    );
    return states.map((row, at) => all.get(row.id) ?? knownSince(row, states[at + 1]));
  };
  return { drive, read, write, list, told };
}

beforeEach(() => {
  forgetFoldersForTest();
  forgetMarksForTest();
  forgetComparedForTest();
});

describe("what the list says of each saved state (D-125)", () => {
  it("is what changed since the one before it, each file read once", async () => {
    const { read, write, list, told, drive } = begin();
    write("0600-a", saved({ x: 1, y: 2, z: 3 }));
    write("0700-b", saved({ x: 1, y: 2, z: 3 }));
    const c = write("0800-c", saved({ x: 1, y: 3, w: 3 }));
    write("0900-d", saved({ x: 1, y: 3, w: 3 }, { components: [{ id: "root" }] }));
    const states = await list();
    expect(await told(states)).toEqual([
      { values: 0, drawing: true },
      { values: 3, drawing: false },
      { values: 0, drawing: false },
      "first",
    ]);
    expect(read).toHaveBeenCalledTimes(4);

    // Another name, a new look at the drive, and a state less: what was read stands.
    drive.change("harbor", c, `${FOLDER}/2026-06-18-0800-other.panel.json`);
    expect(await told(await list())).toHaveLength(4);
    drive.change("harbor", c, null);
    expect(await told(await list())).toEqual([
      { values: 3, drawing: true },
      { values: 0, drawing: false },
      "first",
    ]);
    expect(read).toHaveBeenCalledTimes(4);
  });

  it("is unavailable where one of the two cannot be read, and is found later where it was the way", async () => {
    const { read, write, list, told, drive } = begin();
    write("0600-a", saved({ x: 1 }));
    write("0700-b", "{");
    write("0800-c", saved({ x: 1 }));
    write("0900-d", saved({ x: 2 }));
    expect(await told(await list())).toEqual([
      { values: 1, drawing: false },
      "unavailable",
      "unavailable",
      "first",
    ]);
    expect(read).toHaveBeenCalledTimes(4);
    // What is damaged stays so and is not read again.
    await told(await list());
    expect(read).toHaveBeenCalledTimes(4);

    forgetMarksForTest();
    forgetComparedForTest();
    const states = await list();
    drive.setOffline(true);
    expect(await told(states)).toEqual(["unavailable", "unavailable", "unavailable", "first"]);
    drive.setOffline(false);
    expect((await told(states))[0]).toEqual({ values: 1, drawing: false });
  });

  it("reads the same bytes once, whatever file they lie in", async () => {
    const { read, write, list, told } = begin();
    const text = saved({ x: 1 });
    for (const name of ["0600-a", "0700-b", "0800-c"]) write(name, text);
    const none = { values: 0, drawing: false };
    expect(await told(await list())).toEqual([none, none, "first"]);
    expect(read).toHaveBeenCalledTimes(1);
  });

  it("stops where nobody looks any more", async () => {
    const { read, write, list, told } = begin();
    for (const hour of ["06", "07", "08", "09"]) write(`${hour}00-a`, saved({ hour }));
    const states = await list();
    const before = read.mock.calls.length;
    await told(states, () => false);
    expect(read.mock.calls.length - before).toBeLessThanOrEqual(1);
  });

  it.each([
    ["first", "First saved state"],
    ["unavailable", "Comparison unavailable"],
    [{ values: 0, drawing: false }, "No values changed"],
    [{ values: 1, drawing: false }, "1 value changed"],
    [{ values: 3, drawing: false }, "3 values changed"],
    [{ values: 0, drawing: true }, "The drawing changed"],
    [{ values: 3, drawing: true }, "3 values and the drawing changed"],
  ] as const)("%o in words", (since, words) => {
    expect(sinceWords(since, "First saved state")).toBe(words);
  });
});

describe("the order of the list", () => {
  it("is by time and then by when it was made, and a new name changes none of it", () => {
    const state = (id: string, minute: number | null, name: string): FileState => ({
      from: "drive",
      id,
      place: PLACE,
      name,
      at: minute === null ? null : new Date(2026, 5, 18, 7, minute),
      path: name,
      revision: "1",
      contentId: id,
      size: 1,
      link: null,
      node: null,
      nodeFollows: false,
    });
    const names = ["a", "b", "c", "d"];
    const of = (some: string[]) => [
      state("01B", 12, some[0] ?? ""),
      state("01A", 12, some[1] ?? ""),
      state("01C", null, some[2] ?? ""),
      state("01D", 30, some[3] ?? ""),
    ];
    const ids = (states: readonly FileState[]) => newestFirst(states).map(({ id }) => id);
    expect(ids(of(names))).toEqual(["01D", "01B", "01A", "01C"]);
    expect(ids(of([...names].reverse()).reverse())).toEqual(["01D", "01B", "01A", "01C"]);
  });
});
