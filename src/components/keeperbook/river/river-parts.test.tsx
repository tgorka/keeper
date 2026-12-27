/** Keeperbook's parts on the river (story 3.4), as the river is to mount them. */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import axe from "axe-core";
import type { ReactNode } from "react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import { layPages, type RiverHit } from "@/lib/keeperbook/river/lay-pages";
import { notebookView, rememberView } from "@/lib/keeperbook/river/notebook-view";
import { mayBeNotebook, pageRowTitle } from "@/lib/keeperbook/river/page-row";
import { type PageEntry, type Shelf, ShelfFailure } from "@/lib/keeperbook/shelf";
import type { DrawThumbnail } from "@/lib/keeperbook/thumbnail";
import type { PageElement } from "@/lib/keeperbook/types";
import { FakeShelf, HOME, notebook, page, pageText } from "../shelf/test/fake-shelf";
import { NotebookBar } from "./notebook-bar";
import { NotebookOnStone } from "./notebook-on-stone";
import { NotebookShelf, type NotebookShelfProps } from "./notebook-shelf";
import { PageFacts } from "./page-facts";
import { pageFileType } from "./page-mark";
import { PagePreview } from "./page-preview";
import { useNotebook } from "./use-notebook";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

const BOOK = notebook("Field notes");
const AT = { server: HOME.server, domain: HOME.domain };
const picture = (id: string): PageElement => ({
  type: "image",
  id,
  rev: 1,
  band: "b2",
  x: 0,
  y: 0,
  w: 100,
  h: 80,
  src: `assets/${id}.png`,
  alt: "",
});

/** What this device has, and every question it was asked. */
let shelf: FakeShelf & Pick<Shelf, "pageHere">;
let asked: { operation: string; input: Record<string, unknown> }[];

const draw = vi.fn<DrawThumbnail>();

beforeEach(() => {
  URL.createObjectURL = vi.fn(() => "blob:thumbnail");
  URL.revokeObjectURL = vi.fn();
  draw
    .mockReset()
    .mockImplementation(async (source) =>
      (await source.text()) === null
        ? null
        : { image: new Blob(["x"]), template: "dots", whole: true },
    );
  // biome-ignore lint/suspicious/noDocumentCookie: forgets what the test before chose
  document.cookie = "keeper_keeperbook_shelves=; max-age=0; path=/";
  const entry = (title: string, day: number, more: Partial<PageEntry> = {}) =>
    page(title, Date.UTC(2026, 8, day, 12), { notebook: BOOK, nodeId: `n-${title}`, ...more });
  const fake = new FakeShelf({
    notebooks: [BOOK],
    pages: [entry("North ridge", 12), entry("Lake survey", 10), entry("Packing list", 8)],
  });
  for (const { id } of fake.entries) {
    fake.texts[id] = pageText("dots", [picture("picture001"), picture("picture002")]);
  }
  shelf = Object.assign(fake, {
    pageHere: async ({ id }: { id: string }) => fake.texts[id] ?? null,
  });
  // The river asks for a page's text here alone.
  fake.pageText = () => Promise.reject(new Error("this would bring the page from the network"));
  asked = [];
  resetCoreClientForTest({
    call: async (operation: string, input: Record<string, unknown>) => {
      asked.push({ operation, input });
      if (operation === "files.ls") {
        const { id, drive, path } = BOOK;
        return { folder: { id, drive, path, name: "Field notes", kind: "dir" }, entries: [] };
      }
      if (operation !== "graph.view_node") throw new Error(`nobody may ask ${operation} here`);
      const found = fake.entries.find(({ nodeId }) => nodeId === input.node);
      return {
        locator: found === undefined ? null : { entry_id: found.id },
        parent: null,
        properties:
          input.node === "n-book"
            ? [{ key: "okf:directory", value: `files:home/${BOOK.id}` }]
            : input.node === "n-other"
              ? [{ key: "okf:directory", value: "files:home/elsewhere" }]
              : [],
      };
    },
  } as unknown as CoreClient);
});

const sound = async (root: Element) => {
  const { violations } = await axe.run(root, { rules: { "color-contrast": { enabled: false } } });
  expect(violations.map(({ id, nodes }) => [id, nodes[0]?.html])).toEqual([]);
};

describe("the mark of a row", () => {
  it("is a page's by the extension the graph gives, or by its file's whole name", () => {
    expect(pageRowTitle("North ridge", "page")).toBe("North ridge");
    expect(pageRowTitle("North ridge.page.html", "html")).toBe("North ridge");
    expect(pageRowTitle("North ridge", "html")).toBeNull();
    expect(pageRowTitle("page", "md")).toBeNull();
    expect(pageFileType("Trail conditions", "md")).toBeNull();
  });

  it("shows PAGE and says Keeperbook page", () => {
    const type = pageFileType("North ridge", "page");
    if (type === null) throw new Error("no mark");
    const { container } = render(
      <button type="button">
        <type.Icon className="journey-face-row-icon" />
        {type.title} <span>{type.badge}</span>
      </button>,
    );
    expect(screen.getByRole("button")).toHaveAccessibleName("North ridge Keeperbook page");
    expect(container).toHaveTextContent("PAGE");
    expect(container.querySelector("svg")).toHaveClass("journey-face-row-icon");
  });
});

describe("the preview of a page", () => {
  const preview = (node = "n-North ridge", title = "North ridge") => (
    <PagePreview at={{ ...AT, node }} title={title} date="12 Sep" shelf={shelf} draw={draw} />
  );

  it("shows its top, title, ruling and date, from this device alone", async () => {
    const { container } = render(preview());
    expect(screen.getByRole("heading")).toHaveTextContent("North ridge");
    await waitFor(() => expect(container.querySelector("img")).not.toBeNull());
    expect(screen.getByText("Page · Dots · 12 Sep")).toBeInTheDocument();
    expect(asked.map(({ operation }) => operation)).toEqual(["graph.view_node"]);
  });

  it("says that there is no copy here, and shows it when one came", async () => {
    const [north] = shelf.entries;
    const text = shelf.texts[north.id];
    delete shelf.texts[north.id];
    const { container } = render(preview());
    expect(await screen.findByText("Not on this device yet")).toBeInTheDocument();
    expect(screen.getByText("Page · 12 Sep")).toBeInTheDocument();
    shelf.texts[north.id] = text;
    act(() => shelf.changed());
    await waitFor(() => expect(container.querySelector("img")).not.toBeNull());
  });

  it("reads nothing of a row that is only passed, and nothing twice that did not change", async () => {
    const { unmount } = render(preview());
    unmount();
    await new Promise((resolve) => setTimeout(resolve, 150));
    expect(asked).toEqual([]);
    render(preview("n-Lake survey", "Lake survey"));
    await waitFor(() => expect(draw).toHaveBeenCalledTimes(1));
    act(() => shelf.changed());
    await waitFor(() => expect(asked).toHaveLength(2));
    await act(async () => {});
    expect(draw).toHaveBeenCalledTimes(1);
  });
});

describe("the facts of a page", () => {
  it("are its paper and its pictures", async () => {
    render(<PageFacts at={{ ...AT, node: "n-North ridge" }} shelf={shelf} />);
    expect(await screen.findByText("Dots")).toBeInTheDocument();
    expect(screen.getByText("Pictures").nextSibling).toHaveTextContent("2");
  });

  it("say so where they cannot be known here", async () => {
    shelf.texts = {};
    render(<PageFacts at={{ ...AT, node: "n-North ridge" }} shelf={shelf} />);
    expect(await screen.findAllByText("Not on this device yet")).toHaveLength(2);
  });
});

interface Hit extends RiverHit {
  kind: string;
}
const hit = (title: string, day: string, kind = "Resource"): Hit => ({
  node: { id: `n-${title}`, title, date: `2026-09-${day}` },
  kind,
});
const HITS = [
  hit("North ridge", "12"),
  hit("Sketches", "11", "Collection"),
  hit("Trail conditions", "11"),
  hit("Lake survey", "10"),
  hit("Packing list", "08"),
];

function shelfProps(over: Partial<NotebookShelfProps<Hit>> = {}): NotebookShelfProps<Hit> {
  return {
    notebook: BOOK,
    stone: "n-book",
    items: HITS,
    sort: "date",
    more: false,
    onMore: vi.fn(),
    selected: null,
    onPick: vi.fn(),
    onOpen: vi.fn(),
    onOpenPage: vi.fn(),
    renderRow: ({ node }) => (
      <button type="button" data-row={node.id} data-row-of="n-book">
        {node.title}
      </button>
    ),
    dateOf: (date) => `day ${Number(date.slice(8))}`,
    shelf,
    draw,
    ...over,
  };
}
const tiles = async () =>
  within(await screen.findByRole("list", { name: "Pages of Field notes" })).getAllByRole("link");

describe("a notebook as a shelf on its stone", () => {
  it("shows its pages, and keeps folders and other files as the river's own rows", async () => {
    const { container } = render(<NotebookShelf {...shelfProps()} />);
    await waitFor(async () =>
      expect((await tiles()).map((one) => one.textContent?.trim())).toEqual([
        "North ridge Keeperbook page Dots · day 12",
        "Lake survey Keeperbook page Dots · day 10",
        "Packing list Keeperbook page Dots · day 8",
      ]),
    );
    const rest = screen.getByRole("list", { name: "Folders and other files of Field notes" });
    expect(
      within(rest)
        .getAllByRole("button")
        .map((one) => one.textContent),
    ).toEqual(["Sketches", "Trail conditions"]);
    await sound(container);
  });

  it("picks and opens the river's own rows, which its keys and its preview find by their node", async () => {
    const props = shelfProps({ selected: "n-Lake survey", onMenu: vi.fn() });
    render(<NotebookShelf {...props} />);
    const [north, lake] = await tiles();
    expect(lake).toHaveAttribute("aria-current", "true");
    expect(north).not.toHaveAttribute("aria-current");
    expect(north).toHaveAttribute("data-row", "n-North ridge");
    expect(north).toHaveAttribute("data-row-of", "n-book");
    fireEvent.click(north);
    expect(props.onPick).toHaveBeenCalledWith(HITS[0]);
    fireEvent.doubleClick(north);
    fireEvent.click(screen.getByRole("button", { name: "Open Lake survey" }));
    expect(props.onOpen).toHaveBeenNthCalledWith(1, HITS[0]);
    expect(props.onOpen).toHaveBeenNthCalledWith(2, HITS[3]);
    fireEvent.contextMenu(north);
    expect(props.onMenu).toHaveBeenCalledWith(expect.anything(), HITS[0]);
  });

  it("moves with the arrows over two columns and on into the rows, and keeps the map still", async () => {
    const onMap = vi.fn();
    render(
      // biome-ignore lint/a11y/noStaticElementInteractions: stands for the map around the stone
      <div onKeyDown={onMap}>
        <NotebookShelf {...shelfProps()} />
      </div>,
    );
    const [north, lake, packing] = await tiles();
    act(() => north.focus());
    const press = (key: string) => fireEvent.keyDown(document.activeElement as Element, { key });
    press("ArrowRight");
    expect(lake).toHaveFocus();
    press("ArrowLeft");
    press("ArrowDown");
    expect(packing).toHaveFocus();
    press("ArrowDown");
    expect(screen.getByRole("button", { name: "Sketches" })).toHaveFocus();
    press("ArrowUp");
    expect(packing).toHaveFocus();
    expect(onMap).not.toHaveBeenCalled();
    press("Enter");
    expect(onMap).toHaveBeenCalledTimes(1);
  });

  it("shows a page the map does not know yet first, and opens it at a press", async () => {
    shelf.entries.push(page("Untitled 1", Date.now(), { notebook: BOOK, state: "unsaved" }));
    shelf.texts["p-Untitled 1"] = pageText("dots", []);
    const props = shelfProps();
    render(<NotebookShelf {...props} />);
    const [first] = await tiles();
    expect(first).toHaveTextContent(/^Untitled 1/);
    expect(first).toHaveTextContent("Syncing…");
    expect(first).not.toHaveAttribute("data-row");
    fireEvent.click(first);
    expect(props.onPick).not.toHaveBeenCalled();
    expect(props.onOpenPage).toHaveBeenCalledWith(
      expect.objectContaining({ ...AT, id: "p-Untitled 1", title: "Untitled 1" }),
    );
  });

  it("says when a page has no copy here, brings none, and says why the pages cannot be read", async () => {
    delete shelf.texts["p-Lake survey"];
    // Another version than the tests before drew: thumbnails are kept for the window.
    shelf.entries = shelf.entries.map((one) => ({ ...one, revision: "away" }));
    const { unmount } = render(<NotebookShelf {...shelfProps()} />);
    expect(await screen.findByText("Not on this device yet")).toBeInTheDocument();
    unmount();
    shelf.broken = new Error("no drive");
    render(<NotebookShelf {...shelfProps()} />);
    expect(await screen.findByRole("alert")).toHaveTextContent(/Couldn’t read the pages/);
    shelf.broken = null;
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(await tiles()).toHaveLength(3);
  });

  it("offers what the river's list has not read yet", async () => {
    const props = shelfProps({ more: true });
    render(<NotebookShelf {...props} />);
    fireEvent.click(await screen.findByRole("button", { name: "Show more files" }));
    expect(props.onMore).toHaveBeenCalled();
  });
});

describe("which rows are pages", () => {
  it("loses no row and doubles none, in every order", () => {
    const pages = shelf.entries;
    for (const sort of ["updated", "order", "date", "title"]) {
      const { tiles: laid, rest } = layPages(pages, HITS, sort);
      const all = [...laid.map((one) => one.hit?.node.id), ...rest.map((one) => one.node.id)];
      expect(all.sort()).toEqual(HITS.map(({ node }) => node.id).sort());
    }
    expect(layPages(pages, HITS, "title").tiles.map((one) => one.page.title)).toEqual([
      "Lake survey",
      "North ridge",
      "Packing list",
    ]);
    // While more rows are to come, a page the map knows waits for its own; one it does not know was made this moment.
    const fresh = page("Made now", Date.UTC(2026, 8, 1), { notebook: BOOK });
    const old = page("Far down", Date.UTC(2026, 8, 30), { notebook: BOOK, nodeId: "n-far" });
    const order = (more: boolean) =>
      layPages([...pages, old, fresh], HITS, "date", more).tiles.map((one) => one.page.title);
    expect(order(true)[0]).toBe("Made now");
    expect(order(true).slice(-1)).toEqual(["Far down"]);
    expect(order(false).slice(0, 2).sort()).toEqual(["Far down", "Made now"]);
    // The second version of a page stands behind the first, though the map has no node for it.
    const copy = page("Lake survey", Date.UTC(2026, 8, 30), { notebook: BOOK, conflictCopy: true });
    const beside = layPages([copy, ...pages], HITS, "date").tiles.map((one) => one.page);
    expect(beside.indexOf(copy)).toBe(beside.findIndex((one) => one.title === "Lake survey") + 1);
    // A note called as a page is stays a note.
    const twin = {
      ...hit("Twin", "01"),
      node: { ...hit("Twin", "01").node, title: "North ridge" },
    };
    expect(layPages(pages, [...HITS, twin], "date").rest).toContain(twin);
  });
});

describe("beside a notebook's name", () => {
  const Bar = ({ node }: { node: string }): ReactNode => {
    const here = useNotebook({ ...AT, node }, shelf);
    if (here === null) return <p>a folder</p>;
    return (
      <NotebookBar
        notebook={here.notebook}
        view={here.view}
        onView={here.setView}
        onPress={() => ({ gone: () => false, open: vi.fn() })}
        onRefuse={vi.fn()}
        shelf={shelf}
      />
    );
  };

  it("reads the notebook's files as a list too: so its pages come onto the map", async () => {
    const pages = vi.spyOn(shelf, "pages");
    render(<Bar node="n-book" />);
    await screen.findByRole("button", { name: "Shelf" });
    await waitFor(() => expect(pages).toHaveBeenCalledWith(BOOK, BOOK));
  });

  it("begins as a list, switches with one press, and is as it was left", async () => {
    const { unmount } = render(<Bar node="n-book" />);
    fireEvent.click(await screen.findByRole("button", { name: "Shelf" }));
    expect(screen.getByRole("button", { name: "List" })).toBeInTheDocument();
    unmount();
    render(<Bar node="n-book" />);
    fireEvent.click(await screen.findByRole("button", { name: "List" }));
    expect(notebookView(BOOK)).toBe("list");
  });

  it("keeps the choice for each notebook alone, and forgets the oldest of very many", () => {
    rememberView(BOOK, "shelf");
    expect(notebookView({ ...BOOK, id: "another" })).toBe("list");
    for (let i = 0; i < 60; i += 1) rememberView({ ...BOOK, id: `n${i}` }, "shelf");
    expect(notebookView({ ...BOOK, id: "n59" })).toBe("shelf");
    expect(notebookView(BOOK)).toBe("list");
  });

  it("is not there on any other folder", async () => {
    render(<Bar node="n-other" />);
    await waitFor(() => expect(asked.length).toBeGreaterThan(1));
    await act(async () => {});
    expect(screen.getByText("a folder")).toBeInTheDocument();
    expect([mayBeNotebook("Notebooks"), mayBeNotebook("Journal"), mayBeNotebook(null)]).toEqual([
      true,
      false,
      false,
    ]);
  });

  it("makes one page at a press and opens it, or says why not", async () => {
    const onOpenPage = vi.fn();
    const onRefuse = vi.fn();
    const make = vi.spyOn(shelf, "createPage");
    let gone = false;
    const onPress = vi.fn(() => ({ gone: () => gone, open: onOpenPage }));
    const bar = { notebook: BOOK, view: "list", onView: vi.fn(), onPress, onRefuse } as const;
    render(<NotebookBar {...bar} shelf={shelf} />);
    const button = screen.getByRole("button", { name: "New page" });
    fireEvent.click(button);
    fireEvent.click(button);
    await waitFor(() => expect(onOpenPage).toHaveBeenCalledTimes(1));
    expect(make).toHaveBeenCalledTimes(1);
    expect(onPress).toHaveBeenCalledTimes(1);
    expect(make.mock.calls[0][1]).toBe(BOOK);
    make.mockRejectedValue(new ShelfFailure("offline", "no network"));
    fireEvent.click(button);
    await waitFor(() =>
      expect(onRefuse).toHaveBeenLastCalledWith(
        "Couldn’t make a new page. This device is offline.",
      ),
    );
    // Said where it was pressed, not over the place they went on to.
    onRefuse.mockClear();
    gone = true;
    fireEvent.click(button);
    await waitFor(() => expect(make).toHaveBeenCalledTimes(3));
    await act(async () => {});
    expect(onRefuse).toHaveBeenCalledTimes(1);
    expect(onRefuse).toHaveBeenCalledWith(null);
  });

  it("has no New page where nobody may write, and makes none once that right has gone", async () => {
    const make = vi.spyOn(shelf, "createPage");
    const books = vi.spyOn(shelf, "notebooks");
    const may = (writable: boolean) => books.mockResolvedValue([{ ...BOOK, writable }]);
    may(true);
    render(<Bar node="n-book" />);
    const button = await screen.findByRole("button", { name: "New page" });
    may(false);
    fireEvent.click(button);
    await waitFor(() => expect(button).toHaveAttribute("aria-busy", "false"));
    expect(make).not.toHaveBeenCalled();
    // And as soon as the shelf hears of it the button goes, and comes back with the right.
    act(() => shelf.changed());
    await waitFor(() => expect(screen.queryByRole("button", { name: "New page" })).toBeNull());
    expect(screen.getByRole("button", { name: "Shelf" })).toBeInTheDocument();
    may(true);
    act(() => shelf.changed());
    await screen.findByRole("button", { name: "New page" });
  });

  it("is a notebook nobody may write in on a map that only reads, whatever the drive allows", async () => {
    const onNotebook = vi.fn();
    const parts = {
      at: { ...AT, node: "n-book" },
      onNotebook,
      onPress: () => ({ gone: () => false, open: vi.fn() }),
      onRefuse: vi.fn(),
      shelf,
    };
    const { rerender } = render(<NotebookOnStone {...parts} mayChange={false} />);
    await screen.findByRole("button", { name: "Shelf" });
    expect(screen.queryByRole("button", { name: "New page" })).toBeNull();
    expect(onNotebook.mock.lastCall?.[0].notebook.writable).toBe(false);
    rerender(<NotebookOnStone {...parts} />);
    expect(screen.getByRole("button", { name: "New page" })).toBeInTheDocument();
  });

  it("says why it made none: the notebook is only read now, or is gone", async () => {
    const onRefuse = vi.fn();
    const onPress = () => ({ gone: () => false, open: vi.fn() });
    const make = vi.spyOn(shelf, "createPage");
    const books = vi.spyOn(shelf, "notebooks").mockResolvedValue([{ ...BOOK, writable: false }]);
    const bar = { notebook: BOOK, view: "list", onView: vi.fn(), onPress, onRefuse } as const;
    render(<NotebookBar {...bar} shelf={shelf} />);
    const press = () => fireEvent.click(screen.getByRole("button", { name: "New page" }));
    press();
    const said = (why: string) =>
      waitFor(() => expect(onRefuse).toHaveBeenLastCalledWith(`Couldn’t make a new page. ${why}`));
    await said("You can only read this notebook.");
    books.mockResolvedValue([]);
    press();
    await said("This notebook is not here any more.");
    expect(make).not.toHaveBeenCalled();
  });
});
