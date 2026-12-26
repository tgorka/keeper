/** Notebooks on the real map (story 3.4): the list and the shelf, the pages that are made there, and where nobody may write. */
import { act, cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { band, page } from "@/lib/keeperbook/session/page-fixture";
import { openedLinkStore } from "@/lib/links/open-link";
import { keeperbookStore } from "@/lib/stores/keeperbook";
import { settle } from "@/test/river-map-rig";
import { growRiver, TEAM_IDS } from "../../../../dev/river-fixture";
import { at } from "./test/page-mocks";
import {
  atBook,
  bar,
  book,
  bookNode,
  box,
  disk,
  draw,
  drive,
  idOf,
  inBar,
  openPage,
  river,
  room,
  row,
  strokes,
  tests,
} from "./test/page-rig";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));
vi.mock("@/lib/go-to-view", async (real) => ({
  ...(await real<object>()),
  goToView: vi.fn(() => true),
}));
vi.mock("@/lib/ipc/client", async (real) => (await import("./test/page-mocks")).ipc(await real()));
vi.mock("@/lib/keeperbook/session/journal-store", async (real) =>
  (await import("./test/page-mocks")).journals(await real()),
);
// Pictures need a canvas; their own tests have one.
vi.mock("@/lib/keeperbook/thumbnail", async (real) => ({
  ...(await real<object>()),
  pageThumbnail: async () => null,
}));

describe("a notebook on the river", () => {
  it("is a list with its pages marked, the shelf one press away, and stays as it was left", async () => {
    const { unmount } = await atBook();
    expect(row(idOf("north"))).toHaveTextContent("PAGE");
    expect(row(idOf("north"))).toHaveTextContent("Keeperbook page");
    fireEvent.click(await screen.findByRole("button", { name: "Shelf" }));
    const shelf = await screen.findByRole("list", { name: `Pages of ${book()}` });
    expect(within(shelf).getAllByRole("link")).toHaveLength(2);
    unmount();
    await atBookAgain();
    await screen.findByRole("list", { name: `Pages of ${book()}` });
    fireEvent.click(screen.getByRole("button", { name: "List" }));
    await waitFor(() =>
      expect(screen.queryByRole("list", { name: `Pages of ${book()}` })).toBeNull(),
    );
    expect(row(idOf("north"))).not.toBeNull();
  });
  const atBookAgain = async () => {
    await atBook({}, false).catch(() => {});
  };

  it("opens a page from its tile, and leads back to the shelf", async () => {
    await atBook();
    fireEvent.click(await screen.findByRole("button", { name: "Shelf" }));
    await screen.findByRole("list", { name: `Pages of ${book()}` });
    fireEvent.click(screen.getByRole("button", { name: "Open North ridge" }));
    await waitFor(() => expect(room()).toBe("stone"));
    await screen.findByRole("region", { name: "Writing area" });
    fireEvent.click(inBar("Back to list"));
    await waitFor(() => expect(box()).toBeNull());
    expect(screen.getByRole("list", { name: `Pages of ${book()}` })).toBeInTheDocument();
  });

  it("makes a page and opens it on the stone once the map has it", async () => {
    await atBook();
    fireEvent.click(await screen.findByRole("button", { name: "New page" }));
    await waitFor(() => expect(room()).toBe("stone"), { timeout: 8000 });
    await waitFor(() => expect(bar()).toHaveTextContent("Untitled 1"));
    await screen.findByRole("region", { name: "Writing area" }, { timeout: 8000 });
    expect(keeperbookStore.getState().page).toBeNull();
  });

  it("without a connection it opens the new page in Keeperbook itself, to be written on at once", async () => {
    await atBook();
    const make = await screen.findByRole("button", { name: "New page" });
    drive.offline = true;
    fireEvent.click(make);
    await waitFor(() => expect(keeperbookStore.getState().page?.title).toBe("Untitled 1"), {
      timeout: 20_000,
    });
    const { goToView } = await import("@/lib/go-to-view");
    expect(goToView).toHaveBeenCalledWith("keeperbook");
    drive.back();
  }, 30_000);

  it("has no New page where nobody may write, and makes none anywhere else once the right has gone", async () => {
    await atBook();
    const make = await screen.findByRole("button", { name: "New page" });
    at.writable = false;
    drive.mayWrite = false;
    fireEvent.click(make);
    expect(await screen.findByRole("alert")).toHaveTextContent("You can only read this notebook.");
    expect(disk().headsKept.size).toBe(0);
    expect(room()).toBeNull();
    cleanup();
    await atBook();
    await screen.findByRole("button", { name: "Shelf" });
    expect(screen.queryByRole("button", { name: "New page" })).toBeNull();
  });

  it.each([
    "with a connection",
    "without one",
  ])("leaves whoever walked on where they are while the page is made, %s", async (how) => {
    const { goToView } = await import("@/lib/go-to-view");
    await atBook();
    const make = await screen.findByRole("button", { name: "New page" });
    const made = how === "without one" ? () => {} : drive.hold("files.put");
    drive.offline = how === "without one";
    vi.mocked(goToView).mockClear();
    fireEvent.click(make);
    await settle(300);
    fireEvent.click(document.querySelector('[data-place="parent"] [data-stone-button]') as Element);
    await waitFor(() => expect(river()).toBe("kbn"));
    made();
    await settle(5500);
    expect(room()).toBeNull();
    expect(river()).toBe("kbn");
    expect(goToView).not.toHaveBeenCalled();
    expect(keeperbookStore.getState().page).toBeNull();
    drive.back();
  }, 30_000);

  it("leaves the page they opened meanwhile, too", async () => {
    await atBook();
    const make = await screen.findByRole("button", { name: "New page" });
    const made = drive.hold("files.put");
    fireEvent.click(make);
    await settle(300);
    await openPage(idOf("lake"));
    made();
    await settle(3000);
    expect(bar()).toHaveTextContent("Lake at noon");
  }, 30_000);

  it("shows the newest pages first though the map has read only some of its rows", async () => {
    await atBook({}, true, () => {
      for (let i = 0; i < 130; i += 1) {
        const name = `Page ${String(i).padStart(3, "0")}`;
        drive.file(
          idOf(`p${i}`),
          `wiki/notebooks/${book()}/${name}.page.html`,
          page([band(`q${i}`)], name),
        );
      }
    });
    fireEvent.click(await screen.findByRole("button", { name: "Shelf" }));
    await screen.findByRole("list", { name: `Pages of ${book()}` });
    const titles = () => [...document.querySelectorAll(".kb-tile-title")].map((o) => o.textContent);
    expect(document.querySelector("[data-tile]")).toHaveAttribute("data-row");
    const before = titles().slice(0, 4);
    fireEvent.click(screen.getByRole("button", { name: "Show more files" }));
    await settle(500);
    expect(titles().slice(0, 4)).toEqual(before);
  }, 30_000);

  it("opens the second version of a page in Keeperbook itself, where it needs no node", async () => {
    const { goToView } = await import("@/lib/go-to-view");
    vi.mocked(goToView).mockClear();
    await atBook({}, true, () => {
      drive.file(
        idOf("copy"),
        `wiki/notebooks/${book()}/Lake at noon.page.sync-conflict-20261225-101112-t.html`,
        page([band("z1")], "Lake at noon"),
      );
    });
    fireEvent.click(await screen.findByRole("button", { name: "Shelf" }));
    const shelf = await screen.findByRole("list", { name: `Pages of ${book()}` });
    fireEvent.click(within(shelf).getByRole("link", { name: /Second version/ }));
    await waitFor(() => expect(keeperbookStore.getState().page?.entryId).toBe(idOf("copy")));
    expect(goToView).toHaveBeenCalledWith("keeperbook");
  });

  it.each(["List", "Shelf"])("gives the focus to the page a link leads to: %s", async (view) => {
    await atBook();
    if (view === "Shelf") {
      fireEvent.click(await screen.findByRole("button", { name: "Shelf" }));
      await screen.findByRole("list", { name: `Pages of ${book()}` });
    }
    const node = `kbn-${idOf("north")}`;
    const focus = { kind: "node", domain: "neuradrive", server: "https://hq.example", node };
    act(() =>
      openedLinkStore
        .getState()
        .keep({ kind: "view", view: "journey", focus } as Parameters<
          ReturnType<typeof openedLinkStore.getState>["keep"]
        >[0]),
    );
    await waitFor(() => expect(document.activeElement).toHaveAttribute("data-row", node));
  });

  it("on a map that only reads it is looked at as a list and as a shelf, and its pages are read", async () => {
    await atBook({ changes: false });
    fireEvent.click(await screen.findByRole("button", { name: "Shelf" }));
    await screen.findByRole("list", { name: `Pages of ${book()}` });
    expect(screen.queryByRole("button", { name: "New page" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Open North ridge" }));
    await screen.findByRole("region", { name: "Writing area" }, { timeout: 8000 });
    expect(room()).toBe("stone");
    expect(screen.queryByRole("toolbar", { name: "Writing tools" })).toBeNull();
    expect(
      within(bar() as HTMLElement).queryByRole("button", { name: /^(Undo|Redo|Paper)/ }),
    ).toBeNull();
    fireEvent.click(inBar("More"));
    const more = within(await screen.findByRole("menu")).getAllByRole("menuitem");
    expect(more.map((one) => one.textContent)).not.toEqual(
      expect.arrayContaining([expect.stringMatching(/New page|Rename|Delete/)]),
    );
    fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });
    // No pen of anybody's writes on it.
    draw(1);
    await settle(600);
    expect(strokes()).toHaveLength(0);
  }, 20_000);

  it("other folders have no such bar, and neither has a map whose shell brings no Keeperbook", async () => {
    await atBook({ keeperbook: undefined });
    await settle(200);
    expect(screen.queryByRole("button", { name: "New page" })).toBeNull();
    // The mark is the river's own, and the page opens all the same.
    expect(row(idOf("north"))).toHaveTextContent("PAGE");
    cleanup();
    await atBook();
    await screen.findByRole("button", { name: "New page" });
    fireEvent.click(document.querySelector('[data-place="parent"] [data-stone-button]') as Element);
    await waitFor(() => expect(river()).toBe("kbn"));
    await settle(200);
    expect(screen.queryByRole("button", { name: "New page" })).toBeNull();
    fireEvent.click(document.querySelector('[data-place="parent"] [data-stone-button]') as Element);
    await waitFor(() => expect(river()).toBe(TEAM_IDS.wiki));
  });

  it("calls a page by its title in the list, also where the map still knows its file's name", async () => {
    const { transport } = await atBook();
    const id = `old-${tests}`;
    growRiver.file(bookNode(), `kbn-${id}`, "Harbour walk.page.html", "2026-09-01", {
      extension: "html",
    });
    act(() => transport.emit());
    const old = await waitFor(() => {
      expect(row(id)).not.toBeNull();
      return row(id) as HTMLElement;
    });
    expect(old.querySelector(".journey-face-name")).toHaveTextContent(/^Harbour walk$/);
    expect(old).toHaveTextContent("PAGE");
  });

  it("shows a page's top on the preview stone, and its paper in the Inspector", async () => {
    await atBook();
    fireEvent.click(row(idOf("north")) as HTMLElement);
    const preview = await waitFor(() => {
      const stone = document.querySelector<HTMLElement>("[data-preview]");
      expect(stone?.querySelector(".kb-preview")).not.toBeNull();
      return stone as HTMLElement;
    });
    expect(preview).toHaveTextContent("North ridge");
    expect(preview).toHaveTextContent(/Page/);
    fireEvent.click(within(preview).getByRole("button", { name: "Inspect" }));
    const inspector = await waitFor(() => {
      const found = document.querySelector<HTMLElement>(".journey-water-inspector");
      expect(found).toHaveTextContent("PaperRuled");
      return found as HTMLElement;
    });
    expect(inspector).toHaveTextContent("Keeperbook page");
    expect(inspector).toHaveTextContent("PicturesNone");
  });
});
