import { beforeEach, describe, expect, it } from "vitest";
import { pageFiles } from "@/lib/keeperbook/session/page-files";
import { createMemoryDrive, MEMORY_SERVER } from "@/lib/stores/a2ui/memory-drive";
import {
  askAgain,
  everyFolder,
  folderOf,
  forgetFoldersForTest,
  type NewState,
  type SaveEnd,
  saveState,
} from "@/lib/stores/a2ui/saved-files";
import type { DrivePlace } from "@/lib/stores/a2ui/saved-places";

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
const PANEL = "a".repeat(32);
const OTHER = "b".repeat(32);
const AT = new Date(2026, 5, 18, 7, 12);
const textOfPanel = (panel: string, n = 1) =>
  `${JSON.stringify({ format: 1, panel_id: panel, state: { n } })}\n`;

function begin() {
  const drive = createMemoryDrive([
    { name: "harbor", displayName: "Harbor", kind: "personal", readers: ["Wren"] },
  ]);
  const { filesReadonlyGet: get, filesReadonlyText: text } = drive.shell;
  const files = pageFiles(
    drive.client,
    { server: MEMORY_SERVER, domain: "harbor" },
    { get, text, bytes: async () => new ArrayBuffer(0) },
  );
  return { drive, files, paths: () => Object.keys(drive.files("harbor")) };
}
const ask = (more: Partial<NewState> = {}): NewState => ({
  place: PLACE,
  panelId: PANEL,
  folder: { wanted: "Dawn bird count" },
  name: "First sweep",
  at: AT,
  text: textOfPanel(PANEL),
  ...more,
});

beforeEach(forgetFoldersForTest);

describe("saving a panel's state to a drive (D-125)", () => {
  it("makes the panel's folder and one new file in it, not marked as the person's own writing", async () => {
    const { drive, files, paths } = begin();
    const end = await saveState(files, ask());
    const path = "files/panels/Dawn-bird-count/2026-06-18-0712-First-sweep.panel.json";
    expect(end).toMatchObject({ kind: "saved", state: { name: "First sweep", path } });
    expect(drive.files("harbor")).toEqual({ [path]: textOfPanel(PANEL) });
    expect(paths()).toHaveLength(1);
    const put = drive.calls.find(({ operation }) => operation === "files.put")?.input;
    expect(put).toMatchObject({ create: true });
    expect(put).not.toHaveProperty("written");
  });

  it("never writes over a file: another of the name gets the next number", async () => {
    const { drive, files, paths } = begin();
    await saveState(files, ask());
    const folder = { path: "files/panels/Dawn-bird-count" };
    await saveState(files, ask({ folder, text: textOfPanel(PANEL, 2) }));
    expect(paths().map((path) => path.split("/").pop())).toEqual([
      "2026-06-18-0712-First-sweep.panel.json",
      "2026-06-18-0712-First-sweep-2.panel.json",
    ]);
    expect(Object.values(drive.files("harbor"))[0]).toBe(textOfPanel(PANEL));
  });

  it("knows the folder it has whatever name is confirmed, so its states stay together", async () => {
    const { files, paths } = begin();
    await saveState(files, ask());
    forgetFoldersForTest();
    await saveState(files, ask({ folder: { wanted: "Evening roost" }, name: "Second sweep" }));
    expect(paths().map((path) => path.split("/")[2])).toEqual([
      "Dawn-bird-count",
      "Dawn-bird-count",
    ]);
  });

  it("gives a second panel of one title a folder of its own", async () => {
    const { files, paths } = begin();
    await saveState(files, ask());
    await saveState(files, ask({ panelId: OTHER, text: textOfPanel(OTHER) }));
    expect(paths().map((path) => path.split("/")[2])).toEqual([
      "Dawn-bird-count",
      "Dawn-bird-count-2",
    ]);
  });

  it("writes nothing where the drive is not reached", async () => {
    const { drive, files, paths } = begin();
    drive.setOffline(true);
    await expect(saveState(files, ask())).rejects.toMatchObject({ kind: "offline" });
    expect([paths(), drive.waiting()]).toEqual([[], []]);
  });
});

describe("a put of which it is not known what became (D-125)", () => {
  const unknown = (end: SaveEnd) => {
    if (end.kind !== "unknown") throw new Error(`${end.kind}, not unknown`);
    return end.open;
  };

  it("is saved where the drive has these bytes, though the answer was lost", async () => {
    const { drive, files, paths } = begin();
    drive.nextPut("lost");
    expect(await saveState(files, ask())).toMatchObject({ kind: "saved" });
    expect(paths()).toHaveLength(1);
  });

  it.each([
    "failed",
    "refused",
  ] as const)("waits where it %s after it was queued: its own name is taken, and it is counted up by no second file", async (how) => {
    const { drive, files, paths } = begin();
    drive.nextPut(how);
    const end = await saveState(files, ask());
    expect(end).toMatchObject({ kind: "waiting", name: "First sweep", proposed: false });
    const refused = how === "refused" ? "You may not write to this drive." : null;
    expect(end).toHaveProperty("refused", refused);
    expect([paths(), drive.waiting()]).toEqual([
      [],
      ["files/panels/Dawn-bird-count/2026-06-18-0712-First-sweep.panel.json"],
    ]);
    drive.flush();
    expect(paths()).toHaveLength(1);
  });

  it.each([
    ["files.not_editor", "forbidden"],
    ["files.too_large", "too_large"],
  ] as const)("is told as refused where the drive says so twice and it is not there: %s", async (refuses, kind) => {
    const { drive, files, paths } = begin();
    const folder = { path: "files/panels/Dawn-bird-count" };
    await saveState(files, ask({ folder }));
    drive.setDomains([
      { name: "harbor", displayName: "Harbor", kind: "personal", readers: ["Wren"], refuses },
    ]);
    const before = drive.calls.length;
    const next = ask({ folder, name: "Second" });
    await expect(saveState(files, next)).rejects.toMatchObject({ kind });
    const puts = drive.calls.slice(before).filter(({ operation }) => operation === "files.put");
    expect(puts).toHaveLength(2);
    expect([paths().length, drive.waiting()]).toEqual([1, []]);
  });

  it("is not told as refused where that was the connection's word and it waits all the same", async () => {
    const { drive, files } = begin();
    drive.nextPut("turned_away");
    expect(await saveState(files, ask())).toMatchObject({ kind: "waiting", refused: null });
    expect(drive.waiting()).toHaveLength(1);
  });

  it("is not said to be anything where nobody answers, and is asked about under its own name", async () => {
    const { drive, files, paths } = begin();
    drive.nextPut("silent");
    const open = unknown(await saveState(files, ask()));
    // Still nobody: still not known, and nothing more is sent.
    expect(unknown(await askAgain(files, open, true))).toEqual(open);
    drive.setSilent(false);
    expect(await askAgain(files, open, true)).toMatchObject({ kind: "waiting" });
    expect(drive.waiting()).toHaveLength(1);
    drive.flush();
    expect(await askAgain(files, open, true)).toMatchObject({ kind: "saved" });
    expect(paths()).toHaveLength(1);
  });

  it("is only looked for where the drive may not be written to any more", async () => {
    const { drive, files, paths } = begin();
    drive.nextPut("silent");
    const open = unknown(await saveState(files, ask()));
    drive.setSilent(false);
    const before = drive.calls.length;
    expect(await askAgain(files, open, false)).toEqual({ kind: "unknown", open, taken: false });
    expect(drive.calls.slice(before).map(({ operation }) => operation)).toEqual(["files.ls"]);
    drive.flush();
    const recovered = await askAgain(files, open, false);
    expect(recovered).toMatchObject({ kind: "saved", state: { nodeFollows: true } });
    expect(paths()).toHaveLength(1);
  });

  it("reports nodeFollows on a recovered save according to whether the drive has a graph", async () => {
    for (const hasGraph of [true, false]) {
      const { drive, files } = begin();
      const place = { ...PLACE, hasGraph };
      drive.nextPut("silent");
      const open = unknown(await saveState(files, ask({ place })));
      drive.setSilent(false);
      drive.flush();
      const end = await askAgain(files, open, false);
      expect(end.kind).toBe("saved");
      if (end.kind === "saved") expect(end.state.nodeFollows).toBe(hasGraph);
    }
  });

  it("is found beside its name where another's file came first", async () => {
    const { drive, files } = begin();
    drive.nextPut("silent");
    const open = unknown(await saveState(files, ask()));
    drive.setSilent(false);
    drive.write("harbor", open.path, textOfPanel(PANEL, 2));
    const before = drive.calls.length;
    for (const maySend of [false, true]) {
      expect(await askAgain(files, open, maySend)).toEqual({ kind: "unknown", open, taken: true });
    }
    expect(drive.calls.slice(before).map(({ operation }) => operation)).not.toContain("files.put");
    drive.flush();
    const end = await askAgain(files, open, true);
    expect(end).toMatchObject({ kind: "saved", state: { path: expect.stringContaining("copy") } });
  });

  it("is told as not saved where it is out of the queue again", async () => {
    const { drive, files, paths } = begin();
    drive.nextPut("dropped");
    await expect(saveState(files, ask())).rejects.toMatchObject({ outcome: "dropped" });
    expect([paths(), drive.waiting()]).toEqual([[], []]);
  });

  it("counts up for another state that waits under the same name", async () => {
    const { drive, files } = begin();
    drive.nextPut("failed");
    await saveState(files, ask());
    const folder = { path: "files/panels/Dawn-bird-count" };
    await saveState(files, ask({ folder, text: textOfPanel(PANEL, 2) }));
    drive.flush();
    expect(Object.values(drive.files("harbor")).sort()).toEqual([
      textOfPanel(PANEL),
      textOfPanel(PANEL, 2),
    ]);
  });
});

describe("the saved states of a panel on a drive", () => {
  const write = (
    drive: ReturnType<typeof begin>["drive"],
    folder: string,
    file: string,
    panel: string,
  ) => drive.write("harbor", `files/panels/${folder}/${file}`, textOfPanel(panel));

  it("are the files of the folder whose files hold its id, newest first", async () => {
    const { drive, files } = begin();
    write(drive, "Dawn-bird-count", "2026-06-18-0650-Other.panel.json", OTHER);
    write(drive, "Dawn-bird-count-2", "2026-06-18-0650-At-sunrise.panel.json", PANEL);
    write(drive, "Dawn-bird-count-2", "2026-06-18-0712-First-sweep.panel.json", PANEL);
    drive.write("harbor", "files/panels/Dawn-bird-count-2/notes.md", "no state");
    const found = await folderOf(files, PLACE, PANEL, "Dawn bird count");
    expect(found?.path).toBe("files/panels/Dawn-bird-count-2");
    expect(found?.states.map(({ name }) => name)).toEqual(["First sweep", "At sunrise"]);
  });

  it("are found after the agent called its panel something else", async () => {
    const { drive, files } = begin();
    write(drive, "Dawn-bird-count", "2026-06-18-0712-First-sweep.panel.json", PANEL);
    const found = await folderOf(files, PLACE, PANEL, "Evening roost");
    expect(found?.states).toHaveLength(1);
  });

  it("are not said to be none where a folder could not be looked into", async () => {
    const { drive, files } = begin();
    expect(await folderOf(files, PLACE, PANEL, "Dawn bird count")).toBeNull();
    write(drive, "Dawn-bird-count", "2026-06-18-0712-First-sweep.panel.json", PANEL);
    drive.setOffline(true);
    await expect(folderOf(files, PLACE, PANEL, "Dawn bird count")).rejects.toMatchObject({
      kind: "offline",
    });
  });

  it("are read past a file nobody can read", async () => {
    const { drive, files } = begin();
    write(drive, "Dawn-bird-count", "2026-06-18-0650-At-sunrise.panel.json", PANEL);
    drive.write("harbor", "files/panels/Dawn-bird-count/2026-06-18-0712-x.panel.json", "{");
    const found = await folderOf(files, PLACE, PANEL, "Dawn bird count");
    expect(found?.states).toHaveLength(2);
  });

  it("are every panel's by the names alone, without a file read", async () => {
    const { drive, files } = begin();
    write(drive, "Dawn-bird-count", "2026-06-18-0712-First-sweep.panel.json", PANEL);
    write(drive, "Tides", "2026-06-18-0800-High-water.panel.json", OTHER);
    drive.setOffline(true);
    const folders = await everyFolder(files, PLACE);
    expect(folders.map(({ path }) => path)).toEqual([
      "files/panels/Dawn-bird-count",
      "files/panels/Tides",
    ]);
  });

  it("finds a panel's folder behind files that are too large to be its states", async () => {
    const { drive, files } = begin();
    const at = "files/panels/Birds/2026-06-18";
    drive.write("harbor", `${at}-0600-a.panel.json`, textOfPanel(PANEL));
    const huge = "x".repeat(2 * 1024 * 1024 + 1);
    for (const hour of ["07", "08", "09"])
      drive.write("harbor", `${at}-${hour}00-a.panel.json`, huge);
    expect((await folderOf(files, PLACE, PANEL, "Birds"))?.states).toHaveLength(4);
  });

  it("sets nodeFollows to false on a read-only drive even when an owed cookie remains", async () => {
    const { setPrincipalForTest } = await import("@/lib/stores/a2ui/memory-graph");
    const { oweNode } = await import("@/lib/stores/a2ui/nodes-owed");
    const { writeCookie } = await import("@/components/ui/cookie-writer");
    setPrincipalForTest("ann");
    writeCookie("keeper_a2ui_nodes_owed=; path=/; max-age=0");
    try {
      const { drive, files } = begin();
      const entry = write(drive, "Dawn-bird-count", "2026-06-18-0712-First.panel.json", PANEL);
      oweNode(entry, []);
      const rw = await folderOf(files, { ...PLACE, writable: true }, PANEL, "Dawn bird count");
      const ro = await folderOf(files, { ...PLACE, writable: false }, PANEL, "Dawn bird count");
      expect(rw?.states[0]?.nodeFollows).toBe(true);
      expect(ro?.states[0]?.nodeFollows).toBe(false);
    } finally {
      writeCookie("keeper_a2ui_nodes_owed=; path=/; max-age=0");
      setPrincipalForTest(null);
    }
  });

  it("hides nodeFollows for put-away folders and states except when Undo revives an archived state node", async () => {
    const { setPrincipalForTest } = await import("@/lib/stores/a2ui/memory-graph");
    const { oweNode } = await import("@/lib/stores/a2ui/nodes-owed");
    const { writeCookie } = await import("@/components/ui/cookie-writer");
    setPrincipalForTest("ann");
    writeCookie("keeper_a2ui_nodes_owed=; path=/; max-age=0");
    try {
      const { drive, files } = begin();
      const entry = write(drive, "Dawn-bird-count", "2026-06-18-0712-First.panel.json", PANEL);
      const folderId = drive.idAt("harbor", "files/panels/Dawn-bird-count");
      let folderLifecycle: "active" | "archived" = "archived";
      let stateNode: {
        id: string;
        title: string;
        lifecycle: "active" | "archived" | "merged";
      } | null = null;
      drive.showNodes((id) => {
        if (id === folderId)
          return { id: "node-folder", title: "Dawn bird count", lifecycle: folderLifecycle };
        if (id === entry) return stateNode ?? undefined;
        return undefined;
      });

      // 1) Archived folder + save-owed (revive: false): neither folderOf nor everyFolder reports nodeFollows.
      oweNode(entry, []);
      expect((await folderOf(files, PLACE, PANEL, "Dawn bird count"))?.states[0]?.nodeFollows).toBe(
        false,
      );
      expect((await everyFolder(files, PLACE))[0]?.states[0]?.nodeFollows).toBe(false);

      // 2) Active folder + archived state node + save-owed (revive: false): nodeFollows is false.
      folderLifecycle = "active";
      stateNode = { id: "node-state", title: "First", lifecycle: "archived" };
      expect((await folderOf(files, PLACE, PANEL, "Dawn bird count"))?.states[0]?.nodeFollows).toBe(
        false,
      );

      // 3) Undo-owed (revive: true) on a nodeless state in an archived folder hides nodeFollows (no new node).
      folderLifecycle = "archived";
      stateNode = null;
      oweNode(entry, [], { revive: true });
      const archivedNodeless = await folderOf(files, PLACE, PANEL, "Dawn bird count");
      expect(archivedNodeless?.states[0]?.folderArchived).toBe(true);
      expect(archivedNodeless?.states[0]?.nodeFollows).toBe(false);
      expect((await everyFolder(files, PLACE))[0]?.states[0]?.nodeFollows).toBe(false);

      // 4) Undo-owed (revive: true) on a nodeless state in an active folder still shows nodeFollows.
      folderLifecycle = "active";
      expect((await folderOf(files, PLACE, PANEL, "Dawn bird count"))?.states[0]?.nodeFollows).toBe(
        true,
      );

      // 5) Undo-owed (revive: true) on an archived state node keeps nodeFollows true even in an archived folder.
      folderLifecycle = "archived";
      stateNode = { id: "node-state", title: "First", lifecycle: "archived" };
      expect((await folderOf(files, PLACE, PANEL, "Dawn bird count"))?.states[0]?.nodeFollows).toBe(
        true,
      );
      expect((await everyFolder(files, PLACE))[0]?.states[0]?.nodeFollows).toBe(true);

      // 6) Merged state node never reports nodeFollows, even with revive: true (active or archived folder).
      stateNode = { id: "node-state", title: "First", lifecycle: "merged" };
      expect((await folderOf(files, PLACE, PANEL, "Dawn bird count"))?.states[0]?.nodeFollows).toBe(
        false,
      );
      folderLifecycle = "active";
      expect((await folderOf(files, PLACE, PANEL, "Dawn bird count"))?.states[0]?.nodeFollows).toBe(
        false,
      );
    } finally {
      writeCookie("keeper_a2ui_nodes_owed=; path=/; max-age=0");
      setPrincipalForTest(null);
    }
  });

  it("omits folder and state links when the drive has no graph", async () => {
    const { drive, files } = begin();
    const entry = write(drive, "Dawn-bird-count", "2026-06-18-0712-First.panel.json", PANEL);
    const folderId = drive.idAt("harbor", "files/panels/Dawn-bird-count");
    drive.showNodes((id) => {
      if (id === folderId) {
        return { id: "node-folder", title: "Dawn bird count", lifecycle: "active" };
      }
      if (id === entry) return { id: "node-state", title: "First", lifecycle: "active" };
      return undefined;
    });

    const withGraph = await folderOf(files, { ...PLACE, hasGraph: true }, PANEL, "Dawn bird count");
    expect(withGraph?.link).toBe("keeper://d/harbor/node/node-folder");
    expect(withGraph?.states[0]?.link).toBe("keeper://d/harbor/node/node-state");

    const noGraph = await folderOf(files, { ...PLACE, hasGraph: false }, PANEL, "Dawn bird count");
    expect(noGraph?.link).toBeNull();
    expect(noGraph?.states[0]?.link).toBeNull();

    const allNoGraph = await everyFolder(files, { ...PLACE, hasGraph: false });
    expect(allNoGraph[0]?.link).toBeNull();
    expect(allNoGraph[0]?.states[0]?.link).toBeNull();
  });
});
