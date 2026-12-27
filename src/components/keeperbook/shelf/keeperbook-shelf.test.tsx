import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import axe from "axe-core";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { type PageEntry, ShelfFailure } from "@/lib/keeperbook/shelf";
import type { DrawThumbnail } from "@/lib/keeperbook/thumbnail";
import { KeeperbookShelf, type KeeperbookShelfProps } from "./index";
import { bodyOf } from "./note-reader";
import { FakeShelf, HOME, note, notebook, page, WORK } from "./test/fake-shelf";
import { titleMatches } from "./words";

const FIELD = notebook("Field notes");
const STUDIO = notebook("Studio");

const draw = vi.fn<DrawThumbnail>();

beforeEach(() => {
  // jsdom lays out nothing and has no object addresses.
  URL.createObjectURL = vi.fn(() => "blob:thumbnail");
  URL.revokeObjectURL = vi.fn();
  draw
    .mockReset()
    .mockImplementation(async (source) =>
      (await source.text()) === null
        ? null
        : { image: new Blob(["x"]), template: "ruled", whole: true },
    );
  // biome-ignore lint/suspicious/noDocumentCookie: forgets the drive of the test before
  document.cookie = "keeper_keeperbook_drive=; max-age=0; path=/";
});

function filled() {
  const pages = [
    page("Packing list", 100, { notebook: FIELD }),
    page("North ridge", 300, { notebook: FIELD }),
    page("Studio plan", 200, { notebook: STUDIO }),
  ];
  return new FakeShelf({
    drives: [HOME],
    notebooks: [FIELD, STUDIO],
    pages,
    notes: [note("Route details", "wiki/travel/route.md"), note("Ink", `${STUDIO.path}/ink.md`)],
    texts: Object.fromEntries([
      ...pages.map((one) => [one.id, "text"]),
      ["o-wiki/travel/route.md", "The first train leaves at **5.40**.\n\n- [ ] Map"],
    ]),
  });
}

async function show(shelf: FakeShelf, props: Partial<KeeperbookShelfProps> = {}) {
  const onOpenPage = vi.fn<(page: PageEntry) => void>();
  const all = { shelf, onOpenPage, onLeave: null, draw, ...props };
  const { container, unmount } = render(<KeeperbookShelf {...all} />);
  await waitFor(() =>
    expect(container.querySelector("main")).toHaveAttribute("aria-busy", "false"),
  );
  return { onOpenPage, container, unmount };
}

const tiles = () =>
  within(screen.getByRole("list", { name: "Pages" }))
    .getAllByRole("button")
    .filter((one) => one.hasAttribute("data-page-tile"));
const tile = (title: string) => {
  const found = tiles().find((one) => one.querySelector("[title]")?.textContent === title);
  if (found === undefined) throw new Error(`no tile ${title}`);
  return found;
};
const titles = () => tiles().map((one) => one.querySelector("[title]")?.textContent);

async function choose(title: string, act: string) {
  const more = screen.getByRole("button", { name: `More for ${title}` });
  fireEvent.keyDown(more, { key: "Enter" });
  fireEvent.click(await screen.findByRole("menuitem", { name: act }));
}

const sound = async (root: Element) => {
  const { violations } = await axe.run(root, { rules: { "color-contrast": { enabled: false } } });
  expect(violations.map(({ id, nodes }) => [id, nodes[0]?.html])).toEqual([]);
};

describe("a long notebook", () => {
  it("begins at its top whenever it is chosen, and is where it was after a page", async () => {
    const shelf = filled();
    const { container, unmount } = await show(shelf);
    const main = container.querySelector("main") as HTMLElement;
    const go = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
    const scrolled = (to: number) => {
      main.scrollTop = to;
      fireEvent.scroll(main);
    };
    go("Field notes");
    scrolled(2600);
    go("Recent");
    expect(main.scrollTop).toBe(0);
    // A shorter list: the browser moves it by itself, and says so afterwards.
    scrolled(40);
    go("Field notes");
    expect(main.scrollTop).toBe(0);
    scrolled(700);
    unmount();
    const again = await show(shelf);
    expect(again.container.querySelector("main")?.scrollTop).toBe(700);
  });
});

it("asks again when somebody renamed the page of a tile meanwhile", async () => {
  const shelf = filled();
  const now = { title: "Theirs", file: "Theirs.page.html" };
  const rename = vi.spyOn(shelf, "rename").mockResolvedValueOnce(now).mockResolvedValue(null);
  await show(shelf);
  await choose("North ridge", "Rename page");
  fireEvent.change(await screen.findByRole("textbox", { name: "Name" }), {
    target: { value: "Mine" },
  });
  fireEvent.click(screen.getByRole("button", { name: "Done" }));
  expect(await screen.findByText(/Somebody else named it: Theirs/)).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: "Done" }));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  expect(rename.mock.calls.map(([, name, seen]) => [name, seen])).toEqual([
    ["Mine", { title: null, file: "North ridge.page.html" }],
    ["Mine", now],
  ]);
});

describe("what lies on the shelf", () => {
  it("shows the drive's pages latest first, with notebook and paper, and nothing axe minds", async () => {
    const { container } = await show(filled());
    expect(titles()).toEqual(["North ridge", "Studio plan", "Packing list"]);
    await waitFor(() =>
      expect(tile("North ridge")).toHaveAccessibleName("North ridge Field notes · Ruled"),
    );
    await sound(container);
  });

  it("shows one notebook, and only its notes", async () => {
    await show(filled());
    fireEvent.click(screen.getByRole("button", { name: "Studio" }));
    expect(screen.getByRole("heading", { level: 1 })).toHaveTextContent("Studio");
    expect(screen.getByRole("button", { name: "Studio" })).toHaveAttribute("aria-current", "page");
    expect(titles()).toEqual(["Studio plan"]);
    expect(screen.getByText("Ink")).toBeInTheDocument();
    expect(screen.queryByText("Route details")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Field notes" }));
    expect(screen.queryByRole("heading", { name: "Other notes" })).toBeNull();
  });

  it("shows the pages while the notes are still looked for, and pages alone when that fails", async () => {
    const shelf = filled();
    let found = (_: Awaited<ReturnType<typeof shelf.notes>>) => {};
    const look = vi.fn(
      () =>
        new Promise<Awaited<ReturnType<typeof shelf.notes>>>((resolve) => {
          found = resolve;
        }),
    );
    shelf.notes = look;
    await show(shelf);
    expect(titles()).toHaveLength(3);
    act(() => shelf.changed());
    await act(async () => {});
    expect(look).toHaveBeenCalledTimes(1);
    await act(async () => found(shelf.ordinary));
    expect(screen.getByText("Route details")).toBeInTheDocument();
    shelf.notes = () => Promise.reject(new Error("no map"));
    act(() => shelf.changed());
    await act(async () => {});
    expect(screen.getByText("Route details")).toBeInTheDocument();
    expect(titles()).toHaveLength(3);
  });

  it("says so when there are no pages, once it knows", async () => {
    const shelf = new FakeShelf();
    let answer = (_: PageEntry[]) => {};
    shelf.pages = () =>
      new Promise((resolve) => {
        answer = resolve;
      });
    const { container } = render(
      <KeeperbookShelf shelf={shelf} onOpenPage={vi.fn()} onLeave={null} draw={draw} />,
    );
    await waitFor(() => expect(screen.getByRole("button", { name: "New page" })).toBeDisabled());
    expect(screen.queryByText(/No pages yet/)).toBeNull();
    await act(async () => answer([]));
    expect(
      await screen.findByText("No pages yet. Choose New page to start writing."),
    ).toBeInTheDocument();
    await sound(container);
  });

  it("leads to a drive where this device holds none", async () => {
    const onChooseDrive = vi.fn();
    const shelf = new FakeShelf({ drives: [] });
    const { container } = await show(shelf, { onChooseDrive });
    expect(await screen.findByText("Choose a drive to start writing.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "New page" })).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "Choose drive" }));
    expect(onChooseDrive).toHaveBeenCalled();
    await sound(container);
  });

  it("leads to the server where this device knows none, as no drive can come", async () => {
    const [onChooseDrive, onSetServer] = [vi.fn(), vi.fn()];
    const { container } = await show(new FakeShelf({ drives: [] }), { onChooseDrive, onSetServer });
    expect(await screen.findByText(/^No server is set on this device\./)).toBeInTheDocument();
    expect(screen.queryByText("Choose a drive to start writing.")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Set the server" }));
    expect(onSetServer).toHaveBeenCalled();
    expect(onChooseDrive).not.toHaveBeenCalled();
    await sound(container);
  });

  it("says that its server is out of reach, but not of a moment without it", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const shelf = filled();
      await show(shelf);
      const words = () => screen.queryByText("Offline · Showing what is on this device");
      act(() => shelf.link(false));
      act(() => vi.advanceTimersByTime(2_000));
      act(() => shelf.link(true));
      act(() => vi.advanceTimersByTime(5_000));
      expect(words()).toBeNull();
      act(() => shelf.link(false));
      act(() => vi.advanceTimersByTime(2_000));
      act(() => shelf.link(false));
      act(() => vi.advanceTimersByTime(1_500));
      expect(words()).toBeVisible();
      expect(tiles().length).toBeGreaterThan(0);
      expect(screen.getByRole("button", { name: "New page" })).toBeEnabled();
      act(() => shelf.link(true));
      expect(words()).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("says of a page that waits without a server that it is saved here, not that it syncs", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      const shelf = filled();
      shelf.entries = [page("Alone", 2, { state: "unsaved" })];
      await show(shelf);
      expect(tile("Alone")).toHaveAccessibleName(/Syncing…/);
      act(() => shelf.link(false));
      act(() => vi.advanceTimersByTime(3_500));
      expect(tile("Alone")).toHaveAccessibleName(/Offline · Saved on this device/);
      act(() => shelf.link(true));
      expect(tile("Alone")).toHaveAccessibleName(/Syncing…/);
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps what it showed when a later reading fails offline", async () => {
    const shelf = filled();
    await show(shelf);
    shelf.broken = new ShelfFailure("offline", "no network");
    act(() => shelf.changed());
    expect(await screen.findByText("Offline · Showing what is on this device")).toBeVisible();
    expect(titles()).toHaveLength(3);
    shelf.broken = null;
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(screen.queryByText(/^Offline/)).toBeNull());
  });

  it("never shows one drive under the name of another, and remembers the choice", async () => {
    const shelf = filled();
    shelf.drivesHere = [HOME, WORK];
    shelf.entries.push(page("Budget", 5, { ...WORK, id: "p-budget" }));
    const first = await show(shelf);
    expect(screen.queryByText("Budget")).toBeNull();
    fireEvent.keyDown(screen.getByRole("combobox", { name: "Drive" }), { key: "Enter" });
    fireEvent.click(await screen.findByRole("option", { name: "Studio drive" }));
    expect(screen.queryByText("North ridge")).toBeNull();
    await waitFor(() => expect(titles()).toEqual(["Budget"]));
    first.unmount();
    // Another shelf object: only what was stored tells the drive.
    const again = new FakeShelf({ drives: [HOME, WORK], pages: shelf.entries });
    await show(again);
    await waitFor(() => expect(titles()).toEqual(["Budget"]));
  });

  it("marks a page that is not saved yet and a second version in words", async () => {
    const shelf = filled();
    shelf.entries = [
      page("Alone", 2, { state: "offline" }),
      page("Alone (2)", 1, { conflictCopy: true }),
    ];
    await show(shelf);
    // Its server may well be there: that the drive does not have it yet is no sign.
    expect(tile("Alone")).toHaveAccessibleName(/Saved on this device/);
    expect(tile("Alone")).not.toHaveAccessibleName(/Offline/);
    expect(tile("Alone (2)")).toHaveAccessibleName(
      /Second version\. This page was changed in two places at once\./,
    );
  });
});

describe("a new page", () => {
  it("can be made while the drive's lists cannot be read", async () => {
    const shelf = filled();
    shelf.pages = () => Promise.reject(new ShelfFailure("offline", "no network"));
    const { onOpenPage } = await show(shelf);
    expect(await screen.findByText("This drive isn’t on this device yet.")).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "New page" }));
    await waitFor(() => expect(onOpenPage).toHaveBeenCalled());
  });

  it("is open after one press, in the chosen notebook, and a second press makes no second one", async () => {
    const shelf = filled();
    const create = vi.spyOn(shelf, "createPage");
    const { onOpenPage } = await show(shelf);
    fireEvent.click(screen.getByRole("button", { name: "Studio" }));
    const button = screen.getByRole("button", { name: "New page" });
    fireEvent.click(button);
    fireEvent.click(button);
    await waitFor(() => expect(onOpenPage).toHaveBeenCalledTimes(1));
    expect(create.mock.calls).toEqual([[HOME, STUDIO]]);
    expect(onOpenPage.mock.calls[0][0]).toMatchObject({ title: "Untitled 1", notebook: STUDIO });
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("goes to the notebook used last from Recent and from one that may not be written in", async () => {
    const shelf = filled();
    shelf.books = [FIELD, { ...STUDIO, writable: false }];
    const create = vi.spyOn(shelf, "createPage");
    const { onOpenPage } = await show(shelf);
    fireEvent.click(screen.getByRole("button", { name: "New page" }));
    await waitFor(() => expect(onOpenPage).toHaveBeenCalledTimes(1));
    fireEvent.click(screen.getByRole("button", { name: "Studio" }));
    fireEvent.click(screen.getByRole("button", { name: "New page" }));
    await waitFor(() => expect(onOpenPage).toHaveBeenCalledTimes(2));
    expect(create.mock.calls).toEqual([
      [HOME, null],
      [HOME, null],
    ]);
  });

  it("says why there is none", async () => {
    const shelf = filled();
    shelf.createPage = () => Promise.reject(new Error("disk full"));
    const { onOpenPage } = await show(shelf);
    fireEvent.click(screen.getByRole("button", { name: "New page" }));
    await waitFor(() =>
      expect(screen.getByRole("alert")).toHaveTextContent("Couldn’t make a new page."),
    );
    expect(onOpenPage).not.toHaveBeenCalled();
  });
});

describe("a page on the shelf", () => {
  it("opens with a press", async () => {
    const { onOpenPage } = await show(filled());
    fireEvent.click(tile("Studio plan"));
    expect(onOpenPage).toHaveBeenCalledWith(expect.objectContaining({ title: "Studio plan" }));
  });

  it("is renamed; a blank or taken name keeps the draft and says why", async () => {
    await show(filled());
    await choose("North ridge", "Rename page");
    const dialog = await screen.findByRole("dialog", { name: "Rename page" });
    const field = within(dialog).getByLabelText("Name");
    expect(field).toHaveValue("North ridge");
    const done = within(dialog).getByRole("button", { name: "Done" });
    fireEvent.change(field, { target: { value: "  " } });
    fireEvent.click(done);
    expect(await within(dialog).findByText("Enter a name.")).toBeVisible();
    fireEvent.change(field, { target: { value: "Studio plan" } });
    fireEvent.click(done);
    expect(await within(dialog).findByText("This name is already in use.")).toBeVisible();
    expect(field).toHaveValue("Studio plan");
    await sound(dialog);
    fireEvent.change(field, { target: { value: "South ridge" } });
    fireEvent.click(done);
    await waitFor(() => expect(titles()).toContain("South ridge"));
    await waitFor(() => expect(tile("South ridge")).toHaveFocus());
  });

  it("goes to the trash only after the question", async () => {
    const shelf = filled();
    const remove = vi.spyOn(shelf, "remove");
    await show(shelf);
    await choose("North ridge", "Move to trash");
    let dialog = await screen.findByRole("alertdialog");
    expect(dialog).toHaveAccessibleName("Move “North ridge” to the trash?");
    await sound(dialog);
    fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    expect(remove).not.toHaveBeenCalled();
    await choose("North ridge", "Move to trash");
    dialog = await screen.findByRole("alertdialog");
    fireEvent.click(within(dialog).getByRole("button", { name: "Move to trash" }));
    await waitFor(() => expect(titles()).toEqual(["Studio plan", "Packing list"]));
    expect(remove).toHaveBeenCalledTimes(1);
  });

  it("offers neither where the person may only read", async () => {
    const shelf = filled();
    shelf.entries = [page("Theirs", 1, { notebook: { ...FIELD, writable: false } })];
    await show(shelf);
    expect(screen.queryByRole("button", { name: /^More for/ })).toBeNull();
  });

  it("is reached by arrows from one tab stop", async () => {
    await show(filled());
    const [first, second, third] = tiles();
    expect(tiles().map((one) => one.tabIndex)).toEqual([0, -1, -1]);
    act(() => first.focus());
    fireEvent.keyDown(first, { key: "ArrowRight" });
    expect(second).toHaveFocus();
    expect(tiles().map((one) => one.tabIndex)).toEqual([-1, 0, -1]);
    fireEvent.keyDown(second, { key: "End" });
    expect(third).toHaveFocus();
  });

  it("draws a thumbnail once for a revision and theme, and keeps the old one meanwhile", async () => {
    const shelf = filled();
    shelf.entries = [page("Once", 1)];
    shelf.texts["p-Once"] = "text";
    await show(shelf, { theme: "light" });
    const picture = () => tiles()[0].querySelector("img");
    await waitFor(() => expect(picture()).not.toBeNull());
    act(() => shelf.changed());
    await act(async () => {});
    expect(draw).toHaveBeenCalledTimes(1);
    draw.mockImplementation(() => new Promise(() => {}));
    shelf.entries = [page("Once", 2, { revision: "2" })];
    act(() => shelf.changed());
    await waitFor(() => expect(draw).toHaveBeenCalledTimes(2));
    expect(picture()).not.toBeNull();
  });

  it("is not drawn again when the shelf is read again and nothing changed", async () => {
    const shelf = filled();
    // Like the real one, which makes its entries anew with every reading.
    const read = shelf.pages;
    shelf.pages = async (...of) => (await read(...of)).map((one) => ({ ...one }));
    await show(shelf);
    await waitFor(() => expect(tiles()[0].querySelector("img")).not.toBeNull());
    const settled = draw.mock.calls.length;
    const reads = vi.spyOn(shelf, "pages");
    const seen = new MutationObserver(() => {});
    seen.observe(screen.getByRole("list", { name: "Pages" }), {
      subtree: true,
      childList: true,
      attributes: true,
    });
    act(() => shelf.changed());
    await waitFor(() => expect(reads).toHaveBeenCalled());
    await act(async () => {});
    expect(draw.mock.calls.length).toBe(settled);
    expect(seen.takeRecords()).toEqual([]);
  });

  it("says that a page is not here, and draws it when it comes", async () => {
    const shelf = filled();
    shelf.entries = [page("Far away", 1)];
    await show(shelf);
    expect(await screen.findByText("Not on this device yet")).toBeInTheDocument();
    expect(tile("Far away")).toHaveAccessibleName("Not on this device yet Far away");
    shelf.texts["p-Far away"] = "text";
    act(() => shelf.changed());
    await waitFor(() => expect(screen.queryByText("Not on this device yet")).toBeNull());
  });
});

describe("notebooks", () => {
  it("makes one and shows it", async () => {
    await show(filled());
    fireEvent.click(screen.getByRole("button", { name: "New notebook" }));
    const dialog = await screen.findByRole("dialog", { name: "New notebook" });
    const field = within(dialog).getByLabelText("Name");
    fireEvent.change(field, { target: { value: "Studio" } });
    fireEvent.submit(field);
    expect(await within(dialog).findByText("This name is already in use.")).toBeVisible();
    fireEvent.change(field, { target: { value: "Garden" } });
    fireEvent.submit(field);
    await waitFor(() =>
      expect(screen.getByRole("heading", { level: 1 })).toHaveTextContent("Garden"),
    );
  });
});

describe("other notes", () => {
  it("are found by title in a long list", async () => {
    const shelf = filled();
    shelf.ordinary = [
      ...Array.from({ length: 80 }, (_, i) => note(`Letter ${i}`, `wiki/letters/${i}.md`)),
      note("Łódź żółw", "wiki/city.md", 0),
    ];
    await show(shelf);
    const rows = () => document.querySelectorAll("[data-shelf-note]");
    expect(rows()).toHaveLength(50);
    fireEvent.click(screen.getByRole("button", { name: "Show more notes" }));
    expect(rows()).toHaveLength(81);
    const find = screen.getByRole("searchbox", { name: "Find a note" });
    fireEvent.change(find, { target: { value: "lodz" } });
    await waitFor(() => expect(rows()).toHaveLength(1));
    fireEvent.change(find, { target: { value: "nothing like it" } });
    expect(await screen.findByText("No notes found.")).toBeInTheDocument();
    expect(titleMatches("North ridge", "ridge nor")).toBe(true);
  });

  it("leave private ones out and count those of the notebook, though nothing else is there", async () => {
    const shelf = filled();
    const diary = { ...note("Diary", `${FIELD.path}/diary.md`), tags: ["private"] };
    shelf.ordinary = [...shelf.ordinary, diary];
    const { container } = await show(shelf);
    expect(screen.getByText("1 private")).toBeInTheDocument();
    expect(screen.queryByText("Diary")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Field notes" }));
    expect(screen.getByText("1 private")).toBeInTheDocument();
    expect(screen.queryByText("No notes found.")).toBeNull();
    await sound(container);
    fireEvent.click(screen.getByRole("button", { name: "Studio" }));
    expect(screen.queryByText(/ private$/)).toBeNull();
  });

  it("are read, not written, and Back returns to the row", async () => {
    const onEditNote = vi.fn();
    const { container } = await show(filled(), { onEditNote });
    fireEvent.click(screen.getByRole("button", { name: /Route details/ }));
    expect(screen.getByRole("button", { name: "Back" })).toHaveFocus();
    const words = await screen.findByText(/The first train leaves/);
    expect(words.closest(".cm-content")).toHaveAttribute("contenteditable", "false");
    // A box to tick shows how it is and stays so.
    const box = screen.getByRole("checkbox");
    fireEvent.click(box);
    expect(box).not.toBeChecked();
    expect(screen.getByText("Read only")).toBeInTheDocument();
    expect(screen.queryByRole("toolbar")).toBeNull();
    await sound(container);
    fireEvent.click(screen.getByRole("button", { name: "Open in the editor" }));
    expect(onEditNote).toHaveBeenCalledWith(expect.objectContaining({ title: "Route details" }));
    fireEvent.keyDown(screen.getByRole("button", { name: "Back" }), { key: "Escape" });
    await waitFor(() =>
      expect(screen.getByRole("button", { name: /Route details/ })).toHaveFocus(),
    );
  });

  it("load no picture and offer no link to follow", async () => {
    const shelf = filled();
    shelf.texts["o-wiki/travel/route.md"] =
      "Before\n\n![Map](maps/hut.png)\n\n![Far](https://example.org/map.png)\n\n[Site](https://example.org)\n";
    const { container } = await show(shelf);
    fireEvent.click(screen.getByRole("button", { name: /Route details/ }));
    await screen.findByText("Before");
    // The one beside the note gets no address, and a browser then names it; a foreign one stays text.
    const pictures = [...container.querySelectorAll(".cm-lp-image img")];
    expect(pictures.map((image) => image.getAttribute("src"))).toEqual([""]);
    expect(screen.getByText(/!\[Far\]/)).toBeInTheDocument();
    expect(container.querySelector("img[src]:not([src=''])")).toBeNull();
    expect(container.querySelector("a[href], .cm-lp-followable")).toBeNull();
  });

  it("say when one is not here, and try again", async () => {
    const shelf = filled();
    delete shelf.texts["o-wiki/travel/route.md"];
    await show(shelf);
    fireEvent.click(screen.getByRole("button", { name: /Route details/ }));
    expect(await screen.findByText("This note isn’t on this device yet.")).toBeInTheDocument();
    shelf.texts["o-wiki/travel/route.md"] = "Now it is here";
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText("Now it is here")).toBeInTheDocument();
  });

  it("are shown without the properties at their head", () => {
    expect(bodyOf("---\ntags: [a]\n---\n\n# Title\n")).toBe("# Title\n");
    expect(bodyOf("---\n---\nText")).toBe("Text");
    expect(bodyOf("Text\n---\nmore\n---\n")).toBe("Text\n---\nmore\n---\n");
  });
});

describe("pre-upgrade legacy work recovery", () => {
  it("offers Keep in my account and two-step Discard for preserved legacy pages", async () => {
    const shelf = filled();
    let items = [
      {
        owner: "device\ns1\nhome\np-old-1",
        legacyPrincipal: "device",
        server: "s1",
        domain: "home",
        entryId: "p-old-1",
        title: "Old Field Sketch",
        changedMs: 500,
        pictureCount: 1,
        unattributed: true,
      },
      {
        owner: "account:org:ana\ns1\nhome\np-old-2",
        legacyPrincipal: "account:org:ana",
        server: "s1",
        domain: "home",
        entryId: "p-old-2",
        title: "Old Meeting Notes",
        changedMs: 400,
        pictureCount: 0,
        unattributed: false,
      },
    ];
    shelf.legacyWork = vi.fn(async () => items);
    shelf.adoptLegacy = vi.fn(async (owner: string) => {
      items = items.filter((one) => one.owner !== owner);
      return true;
    });
    shelf.discardLegacy = vi.fn(async (owner: string) => {
      items = items.filter((one) => one.owner !== owner);
      return true;
    });

    const { container } = await show(shelf);
    const section = await screen.findByRole("region", {
      name: "Unsent pages from an earlier version",
    });
    expect(within(section).getByText(/Old Field Sketch/)).toBeInTheDocument();
    expect(within(section).getByText(/1 unsent picture/)).toBeInTheDocument();
    expect(within(section).getByText(/keeper does not know whose they are/)).toBeInTheDocument();
    await sound(container);

    // Keep the first item in current account.
    fireEvent.click(within(section).getAllByRole("button", { name: "Keep in my account" })[0]);
    await waitFor(() =>
      expect(shelf.adoptLegacy).toHaveBeenCalledWith("device\ns1\nhome\np-old-1"),
    );
    await waitFor(() => expect(within(section).queryByText(/Old Field Sketch/)).toBeNull());

    // Two-step discard for the second item: first click asks confirmation without deleting yet.
    fireEvent.click(within(section).getByRole("button", { name: "Discard" }));
    expect(shelf.discardLegacy).not.toHaveBeenCalled();
    fireEvent.click(within(section).getByRole("button", { name: "Keep it" }));
    expect(shelf.discardLegacy).not.toHaveBeenCalled();

    fireEvent.click(within(section).getByRole("button", { name: "Discard" }));
    fireEvent.click(within(section).getByRole("button", { name: "Discard for good" }));
    await waitFor(() =>
      expect(shelf.discardLegacy).toHaveBeenCalledWith("account:org:ana\ns1\nhome\np-old-2"),
    );
    await waitFor(() =>
      expect(
        screen.queryByRole("region", { name: "Unsent pages from an earlier version" }),
      ).toBeNull(),
    );
  });

  it("shows an actionable error when adoptLegacy or discardLegacy returns false", async () => {
    const shelf = filled();
    shelf.legacyWork = vi.fn(async () => [
      {
        owner: "device\ns1\nhome\np-busy",
        legacyPrincipal: "device",
        server: "s1",
        domain: "home",
        entryId: "p-busy",
        title: "Busy Draft",
        changedMs: 100,
        pictureCount: 0,
        unattributed: true,
      },
    ]);
    shelf.adoptLegacy = vi.fn(async () => false);
    shelf.discardLegacy = vi.fn(async () => false);

    await show(shelf);
    const section = await screen.findByRole("region", {
      name: "Unsent pages from an earlier version",
    });
    fireEvent.click(within(section).getByRole("button", { name: "Keep in my account" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      /Couldn’t recover these changes right now/,
    );

    fireEvent.click(within(section).getByRole("button", { name: "Discard" }));
    fireEvent.click(within(section).getByRole("button", { name: "Discard for good" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      /Couldn’t discard these changes right now/,
    );
  });

  it("shows legacy recovery errors even when no writable drive is present", async () => {
    const shelf = filled();
    shelf.drivesHere = [];
    shelf.legacyWork = vi.fn(async () => [
      {
        owner: "device\ns1\nhome\np-nodrive",
        legacyPrincipal: "device",
        server: "s1",
        domain: "home",
        entryId: "p-nodrive",
        title: "No Drive Draft",
        changedMs: 100,
        pictureCount: 0,
        unattributed: true,
      },
    ]);
    shelf.adoptLegacy = vi.fn(async () => false);

    await show(shelf);
    const section = await screen.findByRole("region", {
      name: "Unsent pages from an earlier version",
    });
    fireEvent.click(within(section).getByRole("button", { name: "Keep in my account" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(
      /Couldn’t recover these changes right now/,
    );
  });

  it("closes open note readers and trash dialogs on live account switch and ignores stale recovery completions", async () => {
    const { accountStore, NO_ACCOUNT } = await import("@/lib/stores/account");
    const { hqHolderStore } = await import("@/lib/stores/hq-holder");
    const setActor = (actorId: string, revision: number) => {
      accountStore
        .getState()
        .setSubscribedVm({ ...NO_ACCOUNT, configured: false, state: "none", revision });
      hqHolderStore.getState().setHolder({
        kind: "person",
        server: "https://hq.example",
        actorId,
        clientId: `c-${actorId}`,
      });
    };

    try {
      setActor("alice", 1);
      const shelf = filled();
      const removeSpy = vi.spyOn(shelf, "remove").mockResolvedValue();
      const { container } = await show(shelf);

      // 1. Alice opens a note -> Bob switches in with no drives -> Alice's note disappears immediately.
      fireEvent.click(screen.getByRole("button", { name: /Route details/ }));
      expect(await screen.findByText(/The first train leaves/)).toBeInTheDocument();
      shelf.drivesHere = [];
      act(() => setActor("bob", 2));
      expect(screen.queryByText(/The first train leaves/)).toBeNull();
      expect(screen.queryByText("Route details")).toBeNull();

      // 2. Alice opens a trash confirmation dialog -> Bob switches in -> dialog closes immediately.
      shelf.drivesHere = [HOME];
      act(() => setActor("alice", 3));
      await screen.findByRole("button", { name: /More for North ridge/ });
      await choose("North ridge", "Move to trash");
      expect(await screen.findByRole("alertdialog")).toBeInTheDocument();
      act(() => setActor("bob", 4));
      expect(screen.queryByRole("alertdialog")).toBeNull();
      expect(removeSpy).not.toHaveBeenCalled();

      // 3. A delayed Alice adoptLegacy returning false must not cancel Bob's refresh or leave Bob busy.
      let resolveAliceAdopt: ((ok: boolean) => void) | null = null;
      shelf.legacyWork = vi.fn(async () => {
        const holder = hqHolderStore.getState().holder;
        if (holder?.kind === "person" && holder.actorId === "alice") {
          return [
            {
              owner: "device\nhttps://hq.example\nhome\np-stale",
              legacyPrincipal: "device",
              server: "https://hq.example",
              domain: "home",
              entryId: "p-stale",
              title: "Alice Stale",
              changedMs: 100,
              pictureCount: 0,
              unattributed: true,
            },
          ];
        }
        return [];
      });
      shelf.adoptLegacy = vi.fn(
        () =>
          new Promise<boolean>((resolve) => {
            resolveAliceAdopt = resolve;
          }),
      );
      act(() => setActor("alice", 5));
      const section = await screen.findByRole("region", {
        name: "Unsent pages from an earlier version",
      });
      fireEvent.click(within(section).getByRole("button", { name: "Keep in my account" }));
      act(() => setActor("bob", 6));
      await act(async () => {
        resolveAliceAdopt?.(false);
        await Promise.resolve();
      });
      await waitFor(() =>
        expect(container.querySelector("main")).toHaveAttribute("aria-busy", "false"),
      );
      expect(screen.queryByRole("alert")?.textContent ?? "").toBe("");
    } finally {
      accountStore.setState({
        vm: NO_ACCOUNT,
        mirrorStatus: "pending",
        awaitingSubscription: false,
        mirrorRetryNonce: 0,
      });
      hqHolderStore.setState({ holder: undefined, status: "pending", retryNonce: 0 });
    }
  });

  it("never flashes cached legacy titles across accounts on remount or live switch and resets discard confirm", async () => {
    const { accountStore, NO_ACCOUNT } = await import("@/lib/stores/account");
    const { hqHolderStore } = await import("@/lib/stores/hq-holder");
    const setActor = (actorId: string, revision: number) => {
      accountStore
        .getState()
        .setSubscribedVm({ ...NO_ACCOUNT, configured: false, state: "none", revision });
      hqHolderStore.getState().setHolder({
        kind: "person",
        server: "https://hq.example",
        actorId,
        clientId: `c-${actorId}`,
      });
    };

    try {
      setActor("alice", 1);
      const shelf = filled();
      let resolveBobLegacy:
        | ((items: readonly import("@/lib/keeperbook/shelf").LegacyWork[]) => void)
        | null = null;
      shelf.legacyWork = vi.fn(
        (): Promise<readonly import("@/lib/keeperbook/shelf").LegacyWork[]> => {
          const holder = hqHolderStore.getState().holder;
          if (holder?.kind === "person" && holder.actorId === "alice") {
            return Promise.resolve([
              {
                owner: "account:org:alice\nhttps://hq.example\nhome\np-priv",
                legacyPrincipal: "account:org:alice",
                server: "https://hq.example",
                domain: "home",
                entryId: "p-priv",
                title: "Alice Private Legacy Title",
                changedMs: 100,
                pictureCount: 0,
                unattributed: false,
              },
            ]);
          }
          return new Promise((resolve) => {
            resolveBobLegacy = resolve;
          });
        },
      );
      shelf.discardLegacy = vi.fn(async () => true);

      // 1. Alice sees her legacy item and opens the discard confirmation.
      const first = await show(shelf);
      expect(await screen.findByText(/Alice Private Legacy Title/)).toBeInTheDocument();
      fireEvent.click(screen.getByRole("button", { name: "Discard" }));
      expect(screen.getByRole("button", { name: "Discard for good" })).toBeInTheDocument();

      // 2. Unmount, switch to Bob, remount the SAME singleton shelf -> Bob's very first render
      //    (while Bob's async legacyWork is still pending!) must NOT show Alice's title.
      first.unmount();
      setActor("bob", 2);
      const bobView = render(
        <KeeperbookShelf shelf={shelf} onOpenPage={vi.fn()} onLeave={null} draw={draw} />,
      );
      expect(screen.queryByText(/Alice Private Legacy Title/)).toBeNull();
      expect(screen.queryByRole("button", { name: "Discard for good" })).toBeNull();
      act(() => resolveBobLegacy?.([]));
      await waitFor(() =>
        expect(bobView.container.querySelector("main")).toHaveAttribute("aria-busy", "false"),
      );
      expect(screen.queryByText(/Alice Private Legacy Title/)).toBeNull();
      bobView.unmount();

      // 3. Live switch while mounted: Alice opens discard confirm, switches directly to Bob ->
      //    synchronous render hides Alice's title and clears discard confirm immediately.
      setActor("alice", 3);
      const live = await show(shelf);
      expect(await screen.findByText(/Alice Private Legacy Title/)).toBeInTheDocument();
      fireEvent.click(screen.getByRole("button", { name: "Discard" }));
      expect(screen.getByRole("button", { name: "Discard for good" })).toBeInTheDocument();
      act(() => setActor("bob", 4));
      expect(screen.queryByText(/Alice Private Legacy Title/)).toBeNull();
      expect(screen.queryByRole("button", { name: "Discard for good" })).toBeNull();
      act(() => resolveBobLegacy?.([]));
      live.unmount();
    } finally {
      accountStore.setState({
        vm: NO_ACCOUNT,
        mirrorStatus: "pending",
        awaitingSubscription: false,
        mirrorRetryNonce: 0,
      });
      hqHolderStore.setState({ holder: undefined, status: "pending", retryNonce: 0 });
    }
  });
});
