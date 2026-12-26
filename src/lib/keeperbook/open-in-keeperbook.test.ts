/** On a phone or a tablet a page takes Keeperbook's whole screen (K3-REQ-04, KB/AD-8). */
import { afterEach, describe, expect, it, vi } from "vitest";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { homeStore } from "@/lib/stores/home";
import { keeperbookStore } from "@/lib/stores/keeperbook";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { homeVm } from "@/test/home-vm";
import { rememberDrive } from "./last-drive";
import { newInKeeperbook, openInKeeperbook } from "./open-in-keeperbook";
import { type Notebook, type PageEntry, ShelfFailure, type ShelfPlace } from "./shelf";

vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

const holding = (...domains: string[]) =>
  resetCoreClientForTest({
    call: async () => ({
      domains: domains.map((domain) => ({ domain, server: "https://hq.example" })),
    }),
  } as unknown as CoreClient);
const open = () => openInKeeperbook("alpha", "e1", "Tuesday.page.html");

afterEach(() => {
  // biome-ignore lint/suspicious/noDocumentCookie: the shelf of one test is not the next one's.
  document.cookie = "keeper_keeperbook_drive=; path=/; max-age=0";
  resetCoreClientForTest();
  keeperbookStore.getState().closePage();
  primaryViewStore.getState().setView("inbox");
  homeStore.getState().reset();
  capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES });
});

it("opens the page there", async () => {
  holding("alpha");
  capabilitiesStore.setState({ capabilities: { ...DEFAULT_CAPABILITIES, notes: true } });
  expect(await open()).toBe(true);
  expect(primaryViewStore.getState().view).toBe("keeperbook");
  expect(keeperbookStore.getState().page).toEqual({
    server: "https://hq.example",
    domain: "alpha",
    entryId: "e1",
    title: "Tuesday",
  });
});

it("leaves it to the viewer where Keeperbook is not shown, or the domain is not here", async () => {
  holding("alpha");
  expect(await open()).toBe(false);
  capabilitiesStore.setState({ capabilities: { ...DEFAULT_CAPABILITIES, notes: true } });
  homeStore.getState().applyHome(homeVm({ hiddenViews: ["notes", "keeperbook"] }));
  expect(await open()).toBe(false);
  homeStore.getState().reset();
  holding("beta");
  expect(await open()).toBe(false);
  expect(keeperbookStore.getState().page).toBeNull();
  expect(primaryViewStore.getState().view).toBe("inbox");
});

describe("a new page from the map", () => {
  const server = "https://hq.example";
  const place = (domain: string, drive = "main"): ShelfPlace => ({ server, domain, drive });
  const book = (at: ShelfPlace, name: string, writable = true): Notebook => ({
    ...at,
    id: `id-${name}`,
    name,
    path: `wiki/notebooks/${name}`,
    writable,
  });
  const ALPHA = place("alpha");
  const BETA = place("beta");
  const WORK = book(ALPHA, "Work");
  const folder = (domain: string, node = "n1") => ({ server, domain, node });

  /** The folder pressed from has `path`; `null` where the graph does not answer, as for no folder. */
  function rig(path: string | null, drives = [ALPHA, BETA], books: Notebook[] = [WORK]) {
    resetCoreClientForTest({
      call: async (operation: string) => {
        if (operation !== "graph.view_node" || path === null) throw new Error("not here");
        return { locator: { kind: "internal", path } };
      },
    } as unknown as CoreClient);
    const createPage = vi.fn(
      async (at: ShelfPlace, notebook: Notebook | null) =>
        ({ ...at, id: "p-new", title: "Untitled 1", notebook }) as PageEntry,
    );
    const shelf = {
      drives: async () => drives,
      notebooks: async ({ domain }: ShelfPlace) => books.filter((one) => one.domain === domain),
      createPage,
    };
    return { shelf, createPage };
  }
  const yes = () => true;

  it("goes to the notebook one stands on, or in a folder of, and opens there", async () => {
    for (const path of [WORK.path, `${WORK.path}/assets`]) {
      const { shelf, createPage } = rig(path);
      await newInKeeperbook([folder("alpha")], shelf, yes);
      expect(createPage).toHaveBeenCalledWith(ALPHA, WORK);
    }
    expect(keeperbookStore.getState().page).toEqual({
      server,
      domain: "alpha",
      entryId: "p-new",
      title: "Untitled 1",
    });
    // Over the map, which stays the view: the way back leads to it as it was left.
    expect(keeperbookStore.getState().overMap).toBe(true);
    expect(primaryViewStore.getState().view).toBe("inbox");
  });

  it("leaves the notebook to the shelf elsewhere on the drive, and beside one that begins alike", async () => {
    for (const path of ["wiki/plans", `${WORK.path} 2`, null]) {
      const { shelf, createPage } = rig(path);
      await newInKeeperbook([folder("beta")], shelf, yes);
      expect(createPage).toHaveBeenCalledWith(BETA, null);
    }
  });

  it("never goes to a notebook that is only read", async () => {
    const { shelf, createPage } = rig(WORK.path, [ALPHA], [{ ...WORK, writable: false }]);
    await newInKeeperbook([folder("alpha")], shelf, yes);
    expect(createPage).toHaveBeenCalledWith(ALPHA, null);
  });

  it("takes the drive Keeperbook has open, else the first, where one stands on none to write in", async () => {
    const first = rig(null);
    await newInKeeperbook([], first.shelf, () => false);
    expect(first.createPage).toHaveBeenCalledWith(ALPHA, null);
    keeperbookStore.getState().openPage({ server, domain: "beta", entryId: "e", title: "One" });
    const open = rig(null);
    await newInKeeperbook([folder("gamma")], open.shelf, yes);
    expect(open.createPage).toHaveBeenCalledWith(BETA, null);
  });

  it("takes the drive the shelf shows, though no page is open any more", async () => {
    rememberDrive(BETA);
    const { shelf, createPage } = rig(null);
    await newInKeeperbook([], shelf, yes);
    expect(createPage).toHaveBeenCalledWith(BETA, null);
  });

  it("says a sentence where no drive can be written", async () => {
    const { shelf, createPage } = rig(null, []);
    await expect(newInKeeperbook([], shelf, yes)).rejects.toThrow(ShelfFailure);
    expect(createPage).not.toHaveBeenCalled();
  });

  it("leaves a page alone that was opened over the map meanwhile", async () => {
    const { shelf } = rig(WORK.path);
    const theirs = { server, domain: "alpha", entryId: "theirs", title: "Theirs" };
    const made = newInKeeperbook([folder("alpha")], shelf, yes);
    keeperbookStore.getState().openOverMap(theirs);
    await made;
    expect(keeperbookStore.getState().page).toEqual(theirs);
  });

  it("carries nobody away who has left the map meanwhile", async () => {
    const { shelf, createPage } = rig(WORK.path);
    await newInKeeperbook([folder("alpha")], shelf, () => false);
    expect(createPage).toHaveBeenCalledTimes(1);
    expect(keeperbookStore.getState().page).toBeNull();
    expect(primaryViewStore.getState().view).toBe("inbox");
  });
});
