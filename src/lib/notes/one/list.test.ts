import { describe, expect, it } from "vitest";
import type { NoteRowVm } from "@/lib/ipc/client";
import type { Notebook, OrdinaryNote, PageEntry, ShelfPlace } from "@/lib/keeperbook/shelf";
import { latestFirst } from "./latest";
import { type Asked, oneList, type Sources } from "./list";
import {
  clash,
  type IndexedNote,
  mayDo,
  nowOf,
  type OneNote,
  ofFile,
  ofPage,
  ofRow,
  type VaultAt,
  withoutDoubles,
} from "./note";

const HOME: ShelfPlace = { server: "s", domain: "home", drive: "Highlands" };
const OTHER: ShelfPlace = { ...HOME, drive: "Lowlands" };
const VAULT: VaultAt = { vault: { id: "v", profileId: "v", subfolder: "wiki" }, place: HOME };
const BOOK: Notebook = {
  ...HOME,
  id: "b",
  name: "Field notes",
  path: "wiki/notebooks/Field notes",
  writable: true,
};

function row(title: string, updatedMs: number, more: Partial<NoteRowVm> = {}): IndexedNote {
  const all: NoteRowVm = {
    vaultId: "v",
    id: `id-${title}`,
    path: `${title}.md`,
    title,
    snippet: "",
    hit: null,
    tags: [],
    updatedMs,
    pinned: false,
    archived: false,
    unread: false,
    conflict: false,
    origin: "",
    predicates: [],
    unresolvedTarget: "",
    headRev: "",
    order: { value: 0, source: "default" },
    ...more,
  };
  return ofRow(all, VAULT);
}
const file = (title: string, changedMs: number, more: Partial<OrdinaryNote> = {}) =>
  ofFile({ ...HOME, id: `f-${title}`, title, path: `work/${title}.md`, changedMs, ...more });
const page = (title: string, changedMs: number, more: Partial<PageEntry> = {}) =>
  ofPage({
    ...HOME,
    id: `p-${title}`,
    title,
    notebook: BOOK,
    path: `${BOOK.path}/${title}.page.html`,
    changedMs,
    revision: "1",
    state: "saved",
    conflictCopy: false,
    ...more,
  });

const RECENT: Asked = {
  scope: { kind: "all" },
  notebook: null,
  text: "",
  tagTerms: [],
  flags: [],
  origin: null,
  agentOnly: false,
  pinnedOnly: false,
  includePrivate: false,
  sort: null,
};
const all = (notes: readonly IndexedNote[], total = notes.length) => ({ notes, total });
const list = (sources: Partial<Sources>, asked: Partial<Asked> = {}) =>
  oneList(
    { ...RECENT, ...asked },
    { index: null, files: [], pages: [], vaults: [VAULT], ...sources },
  );
const titles = (notes: readonly OneNote[]) => notes.map((one) => one.title);

describe("Recent", () => {
  it("lays pages between typed notes, the latest first, below what is pinned", () => {
    const { notes, total } = list({
      index: all([row("Pinned", 1, { pinned: true }), row("Trail", 30), row("Train", 10)]),
      pages: [page("Ridge", 40), page("Lake", 20), page("Weekend", 5)],
    });
    expect(titles(notes)).toEqual(["Pinned", "Ridge", "Trail", "Lake", "Train", "Weekend"]);
    expect(total).toBe(6);
  });

  it("never changes the order the index gave", () => {
    const { notes } = list({
      index: all([row("b", 1), row("c", 9), row("a", 5)]),
      pages: [page("Ridge", 7)],
    });
    expect(titles(notes.filter((one) => one.from === "index"))).toEqual(["b", "c", "a"]);
  });

  it("holds the vault's notes, all pages and what lies in a notebook; a README is only searched for", () => {
    const files = [
      file("README", 9),
      file("Packing", 8, { path: "notebooks/x/Packing.md" }),
      file("Loose leaf", 7, { path: "wiki/notebooks/Field notes/Loose leaf.md" }),
    ];
    // The vault is another folder here, so that a notebook lies outside it.
    const vaults = [{ ...VAULT, vault: { ...VAULT.vault, subfolder: "notes" } }];
    const sources = { index: all([row("Trail", 3)]), files, pages: [page("Ridge", 1)], vaults };
    expect(titles(list(sources).notes)).toEqual(["Loose leaf", "Trail", "Ridge"]);
    expect(titles(list(sources, { text: "readme" }).notes)).toContain("README");
  });

  it("holds every file of a drive that has no vault here", () => {
    const files = [file("README", 9), file("Lowland", 8, { ...OTHER })];
    expect(titles(list({ files, vaults: [] }).notes)).toEqual(["README", "Lowland"]);
    expect(titles(list({ files }).notes)).toEqual(["Lowland"]);
  });

  it("names no file of a vault that its index does not name, not in a search either", () => {
    const files = [file("Diary", 9, { path: "WIKI/Diary.md" })];
    const sources = { index: all([row("Trail", 3)]), files };
    expect(titles(list(sources).notes)).toEqual(["Trail"]);
    expect(titles(list(sources, { text: "diary", includePrivate: true }).notes)).not.toContain(
      "Diary",
    );
  });

  it("leaves private files out, counts them, and shows them to who asks", () => {
    const files = [
      file("Diary", 9, { tags: ["private/health"] }),
      file("Privateer", 8, { tags: ["privateer"] }),
    ];
    expect(list({ files, vaults: [] })).toMatchObject({ total: 1, private: 1 });
    expect(titles(list({ files, vaults: [] }).notes)).toEqual(["Privateer"]);
    expect(list({ files, vaults: [] }, { includePrivate: true })).toMatchObject({
      total: 2,
      private: 0,
    });
  });
});

describe("a window of the index", () => {
  it("holds a page back that belongs below its last row, and counts it", () => {
    const window = { index: all([row("Trail", 30), row("Train", 20)], 5) };
    const { notes, total } = list({ ...window, pages: [page("Ridge", 25), page("Lake", 10)] });
    expect(titles(notes)).toEqual(["Trail", "Ridge", "Train"]);
    expect(total).toBe(7);
  });

  it("only ever adds below what was shown, whatever the order", () => {
    // A drive of its own for each seed, full of equal times.
    for (let seed = 1; seed <= 60; seed += 1) {
      let state = seed;
      const random = (below: number) => {
        state = (state * 48271) % 2147483647;
        return state % below;
      };
      const sort = [null, "modified desc", "modified asc", "name asc", "name desc", "created desc"][
        seed % 6
      ];
      const [key, dir] = sort?.split(" ") ?? [];
      const order = (sort === null ? null : { key, dir }) as Asked["sort"];
      const sign = dir === "asc" ? 1 : -1;
      const rows = Array.from({ length: 30 }, (_, n) =>
        row(`${"abcde"[random(5)]} ${n}`, random(12), { pinned: random(9) === 0 }),
      ).sort((a, b) => {
        if (key === "name") return sign * (a.title < b.title ? -1 : 1);
        const [pins, time] = [
          Number(b.row.pinned) - Number(a.row.pinned),
          a.changedMs - b.changedMs,
        ];
        return (key === undefined ? pins : 0) || sign * time || (a.path < b.path ? -1 : 1);
      });
      const pages = Array.from({ length: 12 }, (_, n) =>
        page(`${"abcde"[random(5)]} page ${n}`, random(12)),
      );
      const whole = titles(list({ index: all(rows), pages }, { sort: order }).notes);
      expect(new Set(whole).size).toBe(42);
      for (const size of [0, 1, 7, 29]) {
        const part = list({ index: all(rows.slice(0, size), 30), pages }, { sort: order });
        expect(titles(part.notes)).toEqual(whole.slice(0, part.notes.length));
        expect(part.notes.length).toBeGreaterThanOrEqual(size);
        expect(part.total).toBe(42);
      }
    }
  });

  it("takes ten thousand notes and a thousand pages in its stride", () => {
    const rows = Array.from({ length: 10_000 }, (_, n) => row(`Note ${n}`, 20_000 - n));
    const pages = Array.from({ length: 1000 }, (_, n) => page(`Page ${n}`, 20_000 - n * 10));
    const begun = performance.now();
    expect(list({ index: all(rows), pages }).notes).toHaveLength(11_000);
    // Measured at 131 ms with the making of them, on a busy machine; the line is only against what grows with their square.
    expect(performance.now() - begun).toBeLessThan(2000);
  });
});

describe("another order", () => {
  const index = all([row("Ale", 1), row("Émile", 2), row("Zebra", 3)]);
  it("lays pages in by name, accents aside", () => {
    const pages = [page("echo", 9), page("Łąka", 8)];
    const sort = { key: "name", dir: "asc" } as const;
    expect(titles(list({ index, pages }, { sort }).notes)).toEqual([
      "Ale",
      "echo",
      "Émile",
      "Łąka",
      "Zebra",
    ]);
  });
  it("turns round with the order of the index", () => {
    const pages = [page("echo", 9), page("Łąka", 8)];
    const back = all([...index.notes].reverse());
    const by = (key: "name" | "modified", dir: "asc" | "desc", rows = back) =>
      titles(list({ index: rows, pages }, { sort: { key, dir } }).notes).join(" ");
    expect(by("name", "desc")).toBe("Zebra Łąka Émile echo Ale");
    expect(by("modified", "desc")).toBe("echo Łąka Zebra Émile Ale");
    expect(by("modified", "asc", index)).toBe("Ale Émile Zebra Łąka echo");
  });
  it("puts pages after the notes where it goes by what a page does not have", () => {
    const pages = [page("Older", 8), page("Newer", 9)];
    const sort = { key: "created", dir: "asc" } as const;
    const wanted = ["Ale", "Émile", "Zebra", "Newer", "Older"];
    expect(titles(list({ index, pages }, { sort }).notes)).toEqual(wanted);
  });
});

describe("a search", () => {
  it("puts words in the title first, then words in the text, then what means the same", () => {
    const hit = (why: string) => ({ snippet: "", marks: [], why, score: 1 });
    const found = new Map([
      [page("Packing", 0).key, "text" as const],
      [page("Hut", 0).key, "meaning" as const],
    ]);
    const { notes } = list(
      {
        index: all([
          row("Ridge walk", 5, { hit: hit("both") }),
          row("Weather", 4, { hit: hit("words") }),
          row("Summit", 3, { hit: hit("meaning") }),
        ]),
        pages: [page("Nothing", 99), page("Hut", 1), page("Packing", 98), page("North ridge", 97)],
        found,
      },
      { text: " RIDGE " },
    );
    expect(titles(notes)).toEqual([
      "North ridge",
      "Ridge walk",
      "Packing",
      "Weather",
      "Summit",
      "Hut",
    ]);
  });
});

describe("where one looks", () => {
  const vault = [row("Loose", 9, { path: "notebooks/Field notes/Loose.md" })];
  it("a notebook holds its pages and the notes in it and below, none that is archived or private", () => {
    const path = "notebooks/Field notes/deep";
    const { notes, private: left } = list(
      {
        index: all([
          ...vault,
          row("Deep", 7, { path: `${path}/Deep.md` }),
          row("Old", 6, { path: `${path}/Old.md`, archived: true }),
          row("Diary", 5, { path: `${path}/Diary.md`, tags: ["private"] }),
          row("Elsewhere", 4, { path: "notebooks/Field notes two/Elsewhere.md" }),
        ]),
        pages: [page("Ridge", 8), page("Studio", 7, { notebook: null })],
      },
      { notebook: BOOK },
    );
    expect(titles(notes)).toEqual(["Loose", "Ridge", "Deep"]);
    expect(left).toBe(1);
  });

  it("a folder holds what lies in it, not below", () => {
    const { notes } = list(
      { index: all([...vault, row("Top", 1)]), pages: [page("Ridge", 8)] },
      { scope: { kind: "folder", vaultId: "v", path: "notebooks/Field notes" } },
    );
    expect(titles(notes)).toEqual(["Loose", "Ridge"]);
  });

  it("a space, a tag and a mark are the index's alone, and the list says so", () => {
    const sources = { index: all(vault), pages: [page("Ridge", 8)] };
    const space = { id: "s", name: "Inbox", vaultId: "v", defaultKey: null };
    const narrowings: Partial<Asked>[] = [
      { scope: { kind: "space", spaces: [space] } },
      { tagTerms: [{ tag: "ridge", term: "exclude" }] },
      { flags: ["recording"] },
      { origin: "remote" },
      { agentOnly: true },
      { pinnedOnly: true },
    ];
    for (const asked of narrowings) {
      expect(list(sources, asked)).toMatchObject({ total: 1, indexAlone: true });
    }
    expect(list(sources)).toMatchObject({ total: 2, indexAlone: false });
  });
});

describe("one note", () => {
  it("stands once, however many tell of it", () => {
    // A vault inside a vault: the same file under two ids.
    const inner = { vault: { id: "w", profileId: "v", subfolder: "wiki/notes" }, place: HOME };
    const twice = ofRow({ ...row("Trail", 3).row, vaultId: "w" }, inner);
    const outer = row("Trail", 3, { path: "notes/Trail.md" });
    expect(list({ index: all([outer, twice, row("b", 1)], 9) })).toMatchObject({ total: 8 });
    const [ridge, moved] = [page("Ridge", 2), page("Ridge", 3, { path: "wiki/moved.page.html" })];
    expect(withoutDoubles([ridge, moved])).toEqual([ridge]);
  });

  it("is not another of the same name in another drive or domain", () => {
    const pages = [
      page("Ridge", 3),
      page("Ridge", 2, { ...OTHER, id: "p2" }),
      page("Ridge", 1, { domain: "work" }),
    ];
    expect(list({ pages }).notes).toHaveLength(3);
  });

  it("is found again when the server gave the page its entry, under a new name too", () => {
    const [made, sent] = [page("Untitled 1", 3, { id: "local:1" }), page("Ridge", 4)];
    const present = ({ id }: PageEntry) => (id === "local:1" ? "p-Ridge" : id);
    expect(nowOf(made, [page("Lake", 1), sent], present)).toBe(sent);
    expect(nowOf(made, [sent])).toBeNull();
    expect(nowOf(row("Trail", 1), [row("Trail", 9)])?.changedMs).toBe(9);
  });

  it("shows although nobody said which drive its vault is", () => {
    const lost = ofRow(row("Trail", 3).row, { ...VAULT, place: null });
    expect(list({ index: all([lost]) }).notes).toEqual([lost]);
  });

  it("offers what its kind and its drive allow", () => {
    const acts = (note: OneNote) => [...mayDo(note)];
    expect(acts(row("a", 1))).toEqual(["edit", "pin", "archive", "trash"]);
    expect(acts(row("a", 1, { unread: true, headRev: "7" }))).toContain("markRead");
    expect(acts(row("a", 1, { unread: true }))).not.toContain("markRead");
    expect(acts(file("a", 1))).toEqual([]);
    expect(acts(page("a", 1))).toEqual(["edit", "rename", "trash"]);
    expect(acts(page("a", 1, { state: "read_only" }))).toEqual([]);
    expect(acts(page("a", 1, { notebook: { ...BOOK, writable: false } }))).toEqual([]);
  });

  it("tells a note that has a second version from a page that is one", () => {
    expect(clash(row("a", 1, { conflict: true }))).toBe("has_second");
    expect(clash(page("a", 1, { conflictCopy: true }))).toBe("is_second");
    expect(clash(file("a", 1))).toBeNull();
  });
});

it("sorts equal times by their ids, and leaves what it was given", () => {
  const given = ["c", "a", "b"].map((id) => ({ id, changedMs: id === "b" ? 2 : 1 }));
  expect(latestFirst(given).map(({ id }) => id)).toEqual(["b", "a", "c"]);
  expect(given.map(({ id }) => id)).toEqual(["c", "a", "b"]);
});
