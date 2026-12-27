/** Keeperbook as a whole over the fake drive: shelf, page, what the page asks of the shelf, and Back. */
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { CoreClient } from "@/lib/core";
import { FakeDrive, TARGET } from "@/lib/keeperbook/session/fake-drive";
import type { MemoryDisk } from "@/lib/keeperbook/session/memory-store";
import { band, page, words } from "@/lib/keeperbook/session/page-fixture";

const shell = vi.hoisted(() => ({
  drive: null as unknown,
  phone: false,
  writable: true,
  drives: 1,
  phase: "paired",
}));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));
vi.mock("@/hooks/use-shell-layout", () => ({
  useShellLayout: () => ({ phone: shell.phone, split: false, tablet: false }),
}));
vi.mock("@/lib/ipc/client", async (importOriginal) => {
  const reads = () => (shell.drive as FakeDrive).reads;
  return {
    ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
    filesReadonlyGet: (domain: string, id: string) => reads().get(domain, id),
    filesReadonlyText: (domain: string, id: string) => reads().text(domain, id),
    filesReadonlyBytes: (domain: string, id: string) => reads().bytes(domain, id),
    filesReadonlyRoots: async () =>
      [{ domain: "alpha", drive: "main", write: { writable: shell.writable, reason: null } }].slice(
        0,
        shell.drives,
      ),
    notesVaults: async () => [{ id: "v", profileId: "p", subfolder: "wiki", indexed: true }],
    filesDriveOf: async () => ({ domain: "alpha", drive: "main" }),
    notesWidget: async () => [{ path: "Diary.md" }],
    hqStatusSubscribe: async (told: (vm: unknown) => void) => {
      told({
        phase: shell.phase,
        databases: [],
        holder:
          shell.phase === "paired"
            ? { kind: "person", server: TARGET.server, actorId: "me", clientId: "c1" }
            : { kind: "nobody" },
      });
      return "s1";
    },
    hqStatusUnsubscribe: async () => {},
  };
});
// jsdom has no IndexedDB; the store itself is looked at in a browser.
vi.mock("@/lib/keeperbook/session/journal-store", async (importOriginal) => {
  const { MemoryDisk, MemoryLocks } = await import("@/lib/keeperbook/session/memory-store");
  const [disk, locks] = [new MemoryDisk(), new MemoryLocks()];
  return {
    ...(await importOriginal<typeof import("@/lib/keeperbook/session/journal-store")>()),
    journalStore: () => disk,
    journalLocks: () => locks,
  };
});
// Thumbnails need a canvas; their own tests have one.
vi.mock("@/lib/keeperbook/thumbnail", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/keeperbook/thumbnail")>()),
  pageThumbnail: async () => null,
}));

const WORK = "wiki/notebooks/Work";
let drive: FakeDrive;
let KeeperbookView: React.ComponentType;

beforeEach(async () => {
  // The window's one shelf is made anew for each drive.
  vi.resetModules();
  shell.phone = false;
  shell.writable = true;
  shell.drives = 1;
  shell.phase = "paired";
  drive = new FakeDrive();
  shell.drive = drive;
  for (const at of ["wiki", "wiki/notebooks", WORK]) drive.folders.add(at);
  drive.file("p1", `${WORK}/One.page.html`, page([band("b1", words("t1", "Words on it"))], "One"));
});
afterEach(cleanup);

/** The modules of this test: the reset above made them new. */
async function show() {
  const core = await import("@/lib/core");
  const { client } = drive;
  const call = client.call as (id: string, input: unknown) => Promise<unknown>;
  core.resetCoreClientForTest({
    ...client,
    call: async (id: string, input: unknown) =>
      id === "app.domains" ? { domains: [TARGET] } : call(id, input),
  } as unknown as CoreClient);
  KeeperbookView = (await import("./keeperbook-view")).default;
  const stores = await import("@/lib/stores/keeperbook");
  const views = await import("@/lib/stores/primary-view");
  const { accountStore, NO_ACCOUNT } = await import("@/lib/stores/account");
  const { hqHolderStore } = await import("@/lib/stores/hq-holder");
  accountStore
    .getState()
    .setSubscribedVm({ ...NO_ACCOUNT, configured: false, state: "none", revision: 1 });
  hqHolderStore
    .getState()
    .setHolder(
      shell.phase === "paired"
        ? { kind: "person", server: TARGET.server, actorId: "me", clientId: "c1" }
        : { kind: "nobody" },
    );
  act(() => stores.keeperbookStore.getState().closePage());
  const { ThemeProvider } = await import("next-themes");
  render(
    <ThemeProvider attribute="class" defaultTheme="light" enableSystem={false}>
      <KeeperbookView />
    </ThemeProvider>,
  );
  return { book: stores.keeperbookStore, view: views.primaryViewStore };
}
const openOne = async () => {
  fireEvent.click(await screen.findByRole("button", { name: /^One/ }));
  await screen.findByText("Words on it");
};
const paths = () => [...drive.files.values()].map((file) => file.path).sort();

it("opens a page from the shelf and goes back to it", async () => {
  const { book } = await show();
  await openOne();
  expect(screen.getByText("Work")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Shelf" }));
  await waitFor(() => expect(book.getState().page).toBeNull());
  expect(await screen.findByRole("button", { name: /^One/ })).toBeInTheDocument();
});

it("names no note that its own text alone calls private: the window asks the notes index", async () => {
  drive.graph = true;
  drive.file("n1", "wiki/Diary.md", "#private");
  drive.file("n2", "wiki/Route.md", "");
  await show();
  expect(await screen.findByText("Route")).toBeInTheDocument();
  expect(screen.getByText("1 private")).toBeInTheDocument();
  expect(screen.queryByText("Diary")).toBeNull();
});

it("renames the page's file from the page", async () => {
  await show();
  await openOne();
  fireEvent.click(screen.getByRole("button", { name: /^Rename page/ }));
  const name = await screen.findByRole("textbox", { name: "Name" });
  fireEvent.change(name, { target: { value: "Tuesday" } });
  fireEvent.click(screen.getByRole("button", { name: "Done" }));
  await waitFor(() => expect(paths()).toEqual([`${WORK}/Tuesday.page.html`]));
});

it("does not overwrite a name that comes while the file is being renamed, and asks again", async () => {
  await show();
  await openOne();
  await waitFor(() => expect(drive.live.has("p1")).toBe(true));
  const { createPageModel } = await import("@/lib/keeperbook/page-model");
  const live = () => createPageModel(drive.live.get("p1")?.text ?? "");
  const theirs = async (name: string) => {
    const file = drive.files.get("p1");
    if (file) file.path = `${WORK}/${name}.page.html`;
    const model = live();
    model.apply({ kind: "meta", meta: { title: name } });
    act(() => drive.liveEdit("p1", model.text));
    await screen.findByRole("button", { name: `Rename page, ${name}` });
  };
  fireEvent.click(screen.getByRole("button", { name: "Rename page, One" }));
  const field = await screen.findByRole("textbox", { name: "Name" });
  fireEvent.change(field, { target: { value: "Mine" } });
  await theirs("Second");
  fireEvent.click(screen.getByRole("button", { name: "Done" }));
  await screen.findByText("Somebody else named it: Second");
  // Their move and their title come while mine is on its way, and mine is the last to reach the file.
  const release = drive.hold("files.move");
  fireEvent.click(screen.getByRole("button", { name: "Replace it" }));
  await act(() => drive.until(() => drive.calls.some((one) => one.operation === "files.move")));
  await theirs("Third");
  const file = drive.files.get("p1");
  if (file) file.path = `${WORK}/Mine.page.html`;
  await act(async () => release());
  await screen.findByText("Somebody else named it: Third");
  expect(live().doc.meta.title).toBe("Third");
  await waitFor(() => expect(paths()).toEqual([`${WORK}/Third.page.html`]));
  fireEvent.click(screen.getByRole("button", { name: "Replace it" }));
  await screen.findByRole("button", { name: "Rename page, Mine" });
  await waitFor(() => expect(paths()).toEqual([`${WORK}/Mine.page.html`]));
  await waitFor(() => expect(live().doc.meta.title).toBe("Mine"));
});

it("a person who lost their role saves a copy with what was not sent, and is in it", async () => {
  const { book } = await show();
  await openOne();
  await waitFor(() => expect(drive.live.has("p1")).toBe(true));
  const { openPageSession } = await import("@/lib/keeperbook/session");
  const { coreClient } = await import("@/lib/core");
  const { strokeElement, stroke } = await import("@/lib/keeperbook/session/page-fixture");
  const mine = await openPageSession({ client: coreClient(), target: TARGET, entryId: "p1" });
  await waitFor(() => expect(mine.state.live).toBe(true));
  act(() => {
    mine.model.apply({ kind: "add", elements: [strokeElement("unsent")] });
    drive.follow("p1", { kind: "role_lost", role: "none" });
  });
  // Each step waits for what ends it, not for a clock: a slow machine is no failure.
  const open = new Promise((resolve) => book.subscribe(({ page }) => resolve(page?.title)));
  fireEvent.click(screen.getByRole("button", { name: "Save a copy" }));
  await act(() => drive.until(() => paths().includes(`${WORK}/One 2.page.html`)));
  const copy = [...drive.files.values()].find((file) => file.path.endsWith("One 2.page.html"));
  expect(copy?.text).toContain(stroke("unsent"));
  expect(copy?.text).toContain("Words on it");
  await act(async () => expect(await open).toBe("One 2"));
  await mine.close();
});

it("Android's Back closes what the page has open, then the page, then Keeperbook", async () => {
  shell.phone = true;
  const { book, view } = await show();
  act(() => view.getState().setView("keeperbook"));
  await openOne();
  /** The webview's own: one step back in its history. */
  const back = async () => {
    const popped = new Promise((resolve) =>
      window.addEventListener("popstate", resolve, { once: true }),
    );
    window.history.back();
    await act(async () => void (await popped));
  };
  fireEvent.click(screen.getByRole("button", { name: "More" }));
  expect(await screen.findByText("Page contents")).toBeInTheDocument();
  await back();
  expect(screen.queryByText("Page contents")).toBeNull();
  expect(book.getState().page).not.toBeNull();
  await back();
  expect(book.getState().page).toBeNull();
  expect(view.getState().view).toBe("keeperbook");
  await back();
  expect(view.getState().view).toBe("inbox");
});

it("over a tablet's map Android's Back leads to the map, and a new page stays over it", async () => {
  shell.phone = true;
  const { book, view } = await show();
  act(() => view.getState().setView("journey" as never));
  act(() => book.getState().openOverMap({ ...TARGET, entryId: "p1", title: "One" }));
  expect(await screen.findByText(/Words on it/)).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Back to the river" })).toHaveTextContent("River");
  expect(screen.queryByRole("button", { name: "Shelf" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "More" }));
  fireEvent.click(await screen.findByRole("button", { name: "New page" }));
  await waitFor(() => expect(book.getState().page?.title).toBe("Untitled 1"));
  expect(book.getState().overMap).toBe(true);
  const popped = new Promise((resolve) =>
    window.addEventListener("popstate", resolve, { once: true }),
  );
  window.history.back();
  await act(async () => void (await popped));
  await waitFor(() => expect(book.getState().page).toBeNull());
  expect(view.getState().view).toBe("journey");
});

it("goes on to a new page beside this one, ready to be written on", async () => {
  const { book } = await show();
  await openOne();
  fireEvent.click(screen.getByRole("button", { name: "More" }));
  fireEvent.click(await screen.findByRole("button", { name: "New page" }));
  await waitFor(() => expect(book.getState().page?.title).toBe("Untitled 1"));
  await waitFor(() => expect(paths()).toContain(`${WORK}/Untitled 1.page.html`));
});

it("asks before it goes on where this device lost what was written while the new page was made", async () => {
  const { book } = await show();
  await openOne();
  const { keeperbookShelf } = await import("./shelf-host");
  const { journalStore } = await import("@/lib/keeperbook/session/journal-store");
  const { openPageSession } = await import("@/lib/keeperbook/session");
  const { coreClient } = await import("@/lib/core");
  const { strokeElement } = await import("@/lib/keeperbook/session/page-fixture");
  const mine = await openPageSession({ client: coreClient(), target: TARGET, entryId: "p1" });
  const disk = journalStore() as MemoryDisk;
  const shelf = keeperbookShelf();
  const { createPage } = shelf;
  shelf.createPage = async (...asked) => {
    const made = await createPage(...asked);
    // Nor do the others get it: with them it would be safe, whatever the disk says.
    drive.offline = true;
    disk.broken = true;
    mine.model.apply({ kind: "add", elements: [strokeElement("late")] });
    return made;
  };
  try {
    fireEvent.click(screen.getByRole("button", { name: "More" }));
    fireEvent.click(await screen.findByRole("button", { name: "New page" }));
    expect(await screen.findByText("Leave this page?")).toBeInTheDocument();
    expect(book.getState().page?.title).toBe("One");
  } finally {
    disk.broken = false;
    drive.back();
    shelf.createPage = createPage;
  }
  await mine.close();
});

it("switches day and night on the shelf, and the page follows", async () => {
  await show();
  fireEvent.click(await screen.findByRole("button", { name: "Dark paper" }));
  expect(document.documentElement).toHaveClass("dark");
  await openOne();
  fireEvent.click(screen.getByRole("button", { name: "Light paper" }));
  expect(document.documentElement).not.toHaveClass("dark");
});

it("in the frame of a file a new page is the frame's to open, once it is made and this one may go", async () => {
  await show();
  cleanup();
  const { PageView } = await import("./page-view");
  const { StandIn, StandInFrame } = await import("./page/test/stand-in-frame");
  const frame = new StandIn();
  const location = { ...TARGET, entryId: "p1", title: "One" };
  render(
    <StandInFrame frame={frame}>
      <PageView location={location} fileFrame={frame} />
    </StandInFrame>,
  );
  await waitFor(() => expect(frame.said?.title?.text).toBe("One"));
  await waitFor(() => expect(frame.control("new-page")).toBeDefined());
  await act(async () => frame.control("new-page")?.run(document.body));
  await waitFor(() => expect(frame.opened).toHaveLength(1));
  expect(frame.opened[0]).toMatchObject({
    ...TARGET,
    drive: "main",
    // A page that a test before this one left waiting on this device has the first number.
    name: expect.stringMatching(/^Untitled \d+\.page\.html$/),
  });
  // This page stays until the frame has the other one.
  expect(frame.said?.title?.text).toBe("One");
});

/** The page `entryId` as another surface of keeper has it, and what its More offers once the page knows its notebook. */
async function offered(entryId: string, more: object = {}) {
  await show();
  cleanup();
  const { PageView } = await import("./page-view");
  const onOpen = vi.fn();
  render(<PageView location={{ ...TARGET, entryId, title: "One" }} onOpen={onOpen} {...more} />);
  await screen.findByText(/^Words on it/);
  fireEvent.click(screen.getByRole("button", { name: "More" }));
  await screen.findByRole("button", { name: "Page contents" });
  return { onOpen };
}
/** It comes once the notebook is known, however long that takes. */
const newPage = () => screen.findByRole("button", { name: "New page" });
/** Long enough for the notebook to be known here: then the button would be there. */
async function noNewPage() {
  await act(() => new Promise((resolve) => setTimeout(resolve, 100)));
  expect(screen.queryByRole("button", { name: "New page" })).toBeNull();
}
const LOOSE = "wiki/One.page.html";
const loose = () =>
  drive.file("loose", LOOSE, page([band("b1", words("t1", "Words on it"))], "One"));

it("offers New page beside a page that may only be read, in the same notebook", async () => {
  // As Files opens it, with a reason of its own not to write in this file.
  const { onOpen } = await offered("p1", { readOnly: true });
  expect(screen.getByRole("button", { name: "Eraser" })).toBeDisabled();
  fireEvent.click(await newPage());
  await waitFor(() => expect(onOpen).toHaveBeenCalledTimes(1));
  await waitFor(() =>
    expect(paths().some((one) => /^wiki\/notebooks\/Work\/Untitled/.test(one))).toBe(true),
  );
});

it.each([
  ["whose notebook may only be read", "p1"],
  ["in no notebook, on a drive that may only be read", "loose"],
])("offers none beside a page %s, and makes none in another notebook", async (_, entryId) => {
  shell.writable = false;
  loose();
  await offered(entryId);
  await noNewPage();
});

it("makes a page beside one in no notebook where the shelf chooses, and says in which", async () => {
  loose();
  const { onOpen } = await offered("loose");
  fireEvent.click(await newPage());
  await waitFor(() => expect(onOpen).toHaveBeenCalledTimes(1));
  await waitFor(() =>
    expect(paths().filter((one) => one.includes("Untitled"))).toEqual([
      expect.stringMatching(/^wiki\/notebooks\/Work\/Untitled \d+\.page\.html$/),
    ]),
  );
  cleanup();
  const { PageView } = await import("./page-view");
  render(<PageView location={onOpen.mock.calls[0][0]} onBack={() => {}} />);
  expect(await screen.findByText("Work")).toBeInTheDocument();
});

it("makes none when the right went after it was offered", async () => {
  const { onOpen } = await offered("p1");
  const before = paths();
  const button = await newPage();
  shell.writable = false;
  fireEvent.click(button);
  expect(await screen.findByText(/^That did not work/)).toBeInTheDocument();
  expect(onOpen).not.toHaveBeenCalled();
  expect(paths()).toEqual(before);
});

it("makes nothing of a page that is only shown", async () => {
  await offered("p1", { shown: true });
  await noNewPage();
  expect(screen.queryByRole("toolbar", { name: "Writing tools" })).toBeNull();
});

it("leads a device that knows no server to the place where one is set", async () => {
  shell.drives = 0;
  shell.phase = "noServer";
  const { view } = await show();
  fireEvent.click(await screen.findByRole("button", { name: "Set the server" }));
  const { settingsUiStore } = await import("@/lib/stores/settings-ui");
  expect(settingsUiStore.getState().reveal?.section).toBe("agents-server");
  expect(view.getState().view).toBe("settings");
});
