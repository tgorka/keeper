import { beforeEach, expect, it, vi } from "vitest";
import type { CoreClient } from "@/lib/core";
import { filesDriveOf, notesVaults, notesWidget } from "@/lib/ipc/client";
import type { OrdinaryNote, PageEntry } from "@/lib/keeperbook/shelf";
import { ofFile, ofPage } from "./note";
import { type NotesIndex, notesIndex, withPrivacy } from "./notes-index";
import { notesSource } from "./source";

vi.mock("@/lib/ipc/client", () => ({
  filesDriveOf: vi.fn(),
  notesVaults: vi.fn(),
  notesWidget: vi.fn(),
}));

const PLACE = { server: "s", domain: "home", drive: "Highlands" };
const note = (path: string, more: Partial<OrdinaryNote> = {}): OrdinaryNote => ({
  ...PLACE,
  id: `f:${path}`,
  title: path,
  path,
  changedMs: 1,
  ...more,
});
const page = (title: string, nodeId: string | null): PageEntry => ({
  ...PLACE,
  id: `p:${title}`,
  title,
  notebook: null,
  path: `wiki/notebooks/${title}.page.html`,
  changedMs: 1,
  revision: "1",
  state: "saved",
  conflictCopy: false,
  nodeId,
});

const call = vi.fn();
const client = { call } as unknown as CoreClient;

beforeEach(() => {
  vi.mocked(filesDriveOf).mockReset();
  vi.mocked(notesVaults).mockReset();
  vi.mocked(notesWidget).mockReset();
  call.mockReset();
});

it("says which drive each vault is a folder of, and keeps one whose drive nobody knows", async () => {
  const vm = { subfolder: "wiki", indexed: true, name: "a name", root: "/a/path" };
  vi.mocked(notesVaults).mockResolvedValue([
    { ...vm, id: "v1", profileId: "p1" },
    { ...vm, id: "v2", profileId: "p2" },
    { ...vm, id: "v3", profileId: "p3" },
  ] as never);
  vi.mocked(filesDriveOf).mockImplementation(async (id) =>
    id === "p2" ? null : { domain: id === "p1" ? "home" : "gone", drive: "Highlands" },
  );
  call.mockResolvedValue({ domains: [{ server: "s", domain: "home" }] });
  const found = await notesIndex(client).vaults();
  expect(found.map((one) => one.place)).toEqual([PLACE, null, null]);
  expect(found[0].vault).toEqual({ id: "v1", profileId: "p1", subfolder: "wiki" });
});

it("knows no vault where keeper keeps no notes, and hides no other failure", async () => {
  vi.mocked(notesVaults).mockRejectedValueOnce({ code: "unsupported", message: "" });
  expect(await notesIndex(client).vaults()).toEqual([]);
  vi.mocked(notesVaults).mockRejectedValueOnce({ code: "internal", message: "" });
  await expect(notesIndex(client).vaults()).rejects.toMatchObject({ code: "internal" });
});

it("asks for private notes without touching what the list of Notes asked", async () => {
  vi.mocked(notesWidget).mockResolvedValue([{ path: "Diary.md" }] as never);
  expect(await notesIndex(client).privatePaths("v")).toEqual(new Set(["Diary.md"]));
  expect(notesWidget).toHaveBeenCalledWith("v", "refs", "tag:private");
});

it("goes by the innermost vault, and by none of another drive", async () => {
  const vault = (id: string, subfolder: string, drive = PLACE.drive) => ({
    vault: { id, profileId: "p", subfolder },
    place: { ...PLACE, drive },
    indexed: true,
  });
  const index: NotesIndex = {
    vaults: async () => [
      vault("outer", "wiki"),
      vault("inner", "wiki/deep"),
      vault("other", "work", "Lowlands"),
    ],
    privatePaths: async (id) =>
      new Set({ outer: ["deep/a.md"], inner: ["b.md"], other: ["c.md"] }[id]),
  };
  const files = ["wiki/deep/a.md", "wiki/deep/b.md", "work/c.md"].map((path) => note(path));
  const known = await withPrivacy(files, PLACE, index);
  expect(known.map((one) => one.tags)).toEqual([undefined, ["private"], undefined]);
});

it("finds pages by what is typed on them: by their node, or their entry where they have none", async () => {
  const [ridge, lake, hut, letter] = [
    ofPage(page("Ridge", "n1")),
    ofPage(page("Lake", null)),
    ofPage(page("Hut", "n3")),
    ofFile(note("letter.md", { nodeId: "n4" })),
  ];
  const placed = (id: string, ...reasons: string[]) => ({ placed: { node: { id } }, reasons });
  call
    .mockResolvedValueOnce({
      hits: [placed("somebody-elses", "words"), placed("n1", "words", "meaning")],
      next: "second",
    })
    .mockResolvedValueOnce({
      hits: [placed("n4", "meaning"), { file: { entry: "p:Lake" }, reasons: ["name"] }],
      next: null,
    });
  const source = notesSource({} as never, {} as never, client);
  const found = await source.find(" snow ", [ridge, lake, hut, letter]);
  expect(Object.fromEntries(found)).toEqual({
    [ridge.key]: "text",
    [lake.key]: "text",
    [letter.key]: "meaning",
  });
  expect(call.mock.calls.map(([, input]) => [input.text, input.after])).toEqual([
    ["snow", undefined],
    ["snow", "second"],
  ]);
});

it("asks nothing for no words and no notes, and stops where a common word finds everything", async () => {
  const source = notesSource({} as never, {} as never, client);
  const ridge = ofPage(page("Ridge", "n1"));
  expect((await source.find("  ", [ridge])).size + (await source.find("snow", [])).size).toBe(0);
  expect(call).not.toHaveBeenCalled();
  call.mockResolvedValue({ hits: [], next: "more" });
  await source.find("the", [ridge]);
  expect(call).toHaveBeenCalledTimes(3);
});

it("reads all of a drive that is not the index's to tell", async () => {
  const shelf = {
    pages: vi.fn(async () => [page("Ridge", null)]),
    notes: vi.fn(async () => [note("README.md")]),
    subscribe: vi.fn(() => () => {}),
  };
  const index = { vaults: async () => [], privatePaths: async () => new Set<string>() };
  const read = await notesSource(shelf, index, client).read(PLACE);
  expect([read.pages[0].title, read.files[0].title, read.vaults]).toEqual([
    "Ridge",
    "README.md",
    [],
  ]);
  expect(shelf.pages).toHaveBeenCalledWith(PLACE, null);
});
