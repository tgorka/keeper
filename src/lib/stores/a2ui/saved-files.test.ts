import { beforeEach, describe, expect, it } from "vitest";
import { pageFiles } from "@/lib/keeperbook/session/page-files";
import { createMemoryDrive, MEMORY_SERVER } from "@/lib/stores/a2ui/memory-drive";
import {
  driveSentence,
  everyFolder,
  folderOf,
  forgetFoldersForTest,
  type NewState,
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
    const saved = await saveState(files, ask());
    const path = "files/panels/Dawn-bird-count/2026-06-18-0712-First-sweep.panel.json";
    expect([saved.there, saved.folder, saved.state.path]).toEqual([
      true,
      "files/panels/Dawn-bird-count",
      path,
    ]);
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

  it("finds its own file after an answer that was lost, and makes no second one", async () => {
    const { drive, files, paths } = begin();
    drive.loseNextAnswer();
    const refused = await saveState(files, ask()).catch((error: unknown) => error);
    expect(driveSentence(refused)).toBe("The drive cannot be reached right now.");
    expect(paths()).toHaveLength(1);
    const again = await saveState(files, ask());
    expect([again.there, paths().length]).toEqual([true, 1]);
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
    expect(paths()).toEqual([]);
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
});
