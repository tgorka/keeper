/** A file in two versions on the real stone of Sync: a copy goes by the map's own question, and not while it is the last one. */
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  filesReadonlyList: vi.fn(),
  filesSyncOverview: vi.fn(async () => {
    throw new Error("nobody asks here");
  }),
}));
vi.mock("@/lib/contributions/journey-shell", async () => ({
  DesktopJourneyView: (await import("@/test/map-in-shell")).MapInShell,
}));

import { NO_ANSWER_YET } from "@/lib/files-refusal";
import { filesReadonlyList, filesSyncOverview } from "@/lib/ipc/client";
import { nodeLink } from "@/lib/links/keeper-link";
import { owedStore } from "@/lib/places/owed-deletes";
import { requestRiverPlace } from "@/lib/places/requested-place";
import { syncVm } from "@/lib/places/sync";
import { NOT_READ } from "@/lib/places/sync-state";
import { LAST_LEFT, NOT_ANSWERED, versionsWith } from "@/lib/places/two-versions";
import { RIPE_MS } from "@/lib/presses";
import {
  domainFixture,
  driveFixture,
  overviewFixture,
  versionThere,
} from "@/test/drives-sync-fixture";
import { lateClick } from "@/test/late-click";
import { onAWideMap, standsOn } from "@/test/places-list-rig";
import { inTheShell } from "@/test/river-in-the-shell-rig";
import { back, crumbs, settle } from "@/test/river-map-rig";
import { RIVER_DRIVES, RIVER_IDS } from "../../../../dev/river-fixture";
import { STAYS_OTHER } from "../drive-actions";

onAWideMap();

const PLAN = "plans/week 1.md";
const COPY = "plans/week 1.sync-conflict-20261221-101500-mac2.md";
const OLDER = "plans/week 1.sync-conflict-20261220-101500-shed-pc.md";
const [{ server, domain }] = RIVER_DRIVES;
const at = (path: string) => versionThere(path);
const lies = (...paths: string[]) =>
  vi.mocked(filesReadonlyList).mockResolvedValue({
    entries: paths.map((path) => at(path).entry),
  } as never);

const vmOf = (...conflicts: string[]) => {
  const drives = [driveFixture("main", { conflicts })];
  return { ...overviewFixture(domainFixture(domain, { drives })), server };
};
const place = (link: string | null = null, more: string[] = []) => {
  const original = { title: "week 1.md", link: null, folderLink: null, entry: null };
  const originals = {
    [`${domain}/main/${PLAN}`]: {
      ...original,
      there: [at(PLAN), versionThere(COPY, { link }), ...more.map(at)],
    },
  };
  const sync = syncVm({ ...NOT_READ, vm: vmOf(COPY, ...more), originals }, [], () => null, {
    versions: versionsWith([]),
  });
  if (sync === null) throw new Error("no Sync");
  return sync;
};
const files = {
  rename: vi.fn(),
  deletePlan: vi.fn(async (_domain: string, _drive: string, path: string) => ({
    question: `Delete “${path}”?`,
    detail: "It is deleted from the drive.",
    confirm: "Delete",
    refusal: null,
  })),
  delete: vi.fn(async () => undefined),
};
/** The deletes the drive was asked for. */
const deleted = vi.fn((_: unknown) => ({ outcome: "accepted" }));
const answer = (operation: string, input: unknown) =>
  operation === "files.delete" ? deleted(input) : undefined;
const stand = async (more = {}, link: string | null = null, copies: string[] = []) => {
  await inTheShell({
    places: [place(link, copies)],
    more: { files, ...more } as never,
    drives: { answer } as never,
  });
  act(() => requestRiverPlace("sync"));
  return screen.findByRole("list", { name: "Sync entries" });
};
const dialog = () => screen.findByRole("dialog", { name: /^Delete/ });
/** The question for the copy once it can be answered, on a clock that stands: however slow the machine is, the next press comes at once. */
async function asked(more: string[] = []) {
  const rows = await stand({}, null, more);
  const atMs = Date.now();
  const clock = vi.spyOn(Date, "now").mockReturnValue(atMs);
  // The newest copy stands first.
  fireEvent.click(within(rows).getAllByRole("button", { name: "Delete…" })[0]);
  const asks = await dialog();
  await waitFor(() => expect(asks).toHaveTextContent(/stays?\./));
  const yes = () => within(asks).getByRole("button", { name: /^(Delete|Ask once more)/ });
  return { asks, yes, clock, atMs };
}

beforeEach(() => {
  vi.clearAllMocks();
  // What was deleted in one test would be owed in the next.
  owedStore.setState({}, true);
});
afterEach(() => void vi.restoreAllMocks());

describe("a copy on the stone of Sync", () => {
  it("goes by the map's own question", async () => {
    lies(PLAN, COPY);
    const { asks, yes, clock, atMs } = await asked();
    // It is called what its row calls it, with the file's name beside it.
    expect(screen.getByText("The version that was on mac2")).toBeInTheDocument();
    expect(asks).toHaveTextContent("Delete “The version that was on mac2” of “week 1.md”?");
    // Which of the two stays is said, and Cancel has the keys.
    expect(asks).toHaveTextContent("“week 1.md” stays.");
    await waitFor(() => expect(document.activeElement).toHaveTextContent("Cancel"));
    // The second click of two was for what stood there before.
    fireEvent.click(yes());
    await settle();
    expect(deleted).not.toHaveBeenCalled();
    clock.mockReturnValue(atMs + RIPE_MS);
    expect(yes()).toBeEnabled();
    fireEvent.click(yes());
    await waitFor(() =>
      expect(deleted).toHaveBeenCalledExactlyOnceWith({
        target: { server, domain },
        entry: `e:${COPY}`,
        expected_revision: "3",
      }),
    );
    // Never by where it lies: something else may be called so by then.
    expect(files.delete).not.toHaveBeenCalled();
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("does not go by a second click that a busy page hears late, and goes though a palm lies on the screen", async () => {
    lies(PLAN, COPY);
    const { yes, clock, atMs } = await asked();
    clock.mockReturnValue(atMs + RIPE_MS + 100);
    lateClick(yes(), RIPE_MS + 50);
    await settle();
    expect(deleted).not.toHaveBeenCalled();
    fireEvent.pointerDown(document.body, { pointerId: 9 });
    clock.mockReturnValue(atMs + RIPE_MS * 3);
    lateClick(yes(), 0, 1);
    await waitFor(() => expect(deleted).toHaveBeenCalledOnce());
  });

  it("does not go by a key that is held since before the question could be answered", async () => {
    lies(PLAN, COPY);
    const rows = await stand();
    const atMs = Date.now();
    const clock = vi.spyOn(Date, "now").mockReturnValue(atMs);
    const press = within(rows).getByRole("button", { name: "Delete…" });
    fireEvent.click(press);
    const asks = await dialog();
    fireEvent.keyDown(document.activeElement ?? press, { key: "Enter", code: "Enter" });
    clock.mockReturnValue(atMs + 1);
    await waitFor(() => expect(asks).toHaveTextContent("“week 1.md” stays."));
    clock.mockReturnValue(atMs + 10 * RIPE_MS);
    const yes = within(asks).getByRole("button", { name: /^Delete/ });
    yes.focus();
    // It repeats, and a button is pressed by each repeat.
    fireEvent.keyDown(yes, { key: "Enter", code: "Enter", repeat: true });
    fireEvent.click(yes);
    await settle();
    expect(deleted).not.toHaveBeenCalled();
    fireEvent.keyUp(yes, { key: "Enter", code: "Enter" });
    await act(async () => void (await new Promise((done) => setTimeout(done, RIPE_MS + 20))));
    fireEvent.click(yes);
    await waitFor(() => expect(deleted).toHaveBeenCalledOnce());
  });

  it("is asked for once more by the same button where another one stays than was said", async () => {
    lies(PLAN, COPY, OLDER);
    const { asks, yes, clock, atMs } = await asked([OLDER]);
    expect(asks).toHaveTextContent("“week 1.md” and “The version that was on shed-pc” stay.");
    clock.mockReturnValue(atMs + RIPE_MS);
    // The older copy went meanwhile.
    lies(PLAN, COPY);
    fireEvent.click(yes());
    expect(await within(asks).findByRole("alert")).toHaveTextContent(STAYS_OTHER);
    expect(yes()).toHaveTextContent("Ask once more");
    yes().focus();
    fireEvent.click(yes());
    await waitFor(() => expect(asks).toHaveTextContent("“week 1.md” stays."));
    expect(within(asks).queryByRole("alert")).toBeNull();
    expect(yes()).toHaveTextContent(/^Delete$/);
    await waitFor(() => expect(document.activeElement).toHaveTextContent("Cancel"));
    // The second click of two does not answer what it asked for.
    fireEvent.click(yes());
    await settle();
    expect(deleted).not.toHaveBeenCalled();
    clock.mockReturnValue(atMs + 2 * RIPE_MS);
    fireEvent.click(yes());
    await waitFor(() => expect(deleted).toHaveBeenCalledOnce());
  });

  it("whose delete nobody answered is not said to be there still, and is not asked for again", async () => {
    lies(PLAN, COPY);
    const { asks, yes, clock, atMs } = await asked();
    clock.mockReturnValue(atMs + RIPE_MS);
    deleted.mockImplementationOnce(() => {
      const message = "sent; no receipt yet: 01J0";
      throw { code: "UNAVAILABLE", reason: "unanswered", message, retryable: true };
    });
    fireEvent.click(yes());
    expect(await within(asks).findByRole("alert")).toHaveTextContent(NO_ANSWER_YET);
    await waitFor(() => expect(yes()).toBeEnabled());
    fireEvent.click(yes());
    await waitFor(() => expect(within(asks).getByRole("alert")).toHaveTextContent(NOT_ANSWERED));
    expect(deleted).toHaveBeenCalledOnce();
  });

  it("stays while it is the last version, and is told so", async () => {
    lies(COPY);
    const rows = await stand();
    fireEvent.click(within(rows).getByRole("button", { name: "Delete…" }));
    const asks = await dialog();
    expect(await within(asks).findByRole("alert")).toHaveTextContent(LAST_LEFT);
    expect(within(asks).getByRole("button", { name: /^Delete/ })).toBeDisabled();
    expect(files.deletePlan).not.toHaveBeenCalled();
  });

  it("opens over that stone though it has no node, and Back leads to its row", async () => {
    lies(PLAN, COPY);
    await stand({ LeafViewer: () => <p>The words of the copy.</p> });
    const row = () =>
      document.querySelector<HTMLElement>(`[data-place-row$="${CSS.escape(COPY.slice(6))}"]`);
    fireEvent.doubleClick(row() as HTMLElement);
    expect(await screen.findByText("The words of the copy.")).toBeInTheDocument();
    await waitFor(() => expect(crumbs().join(" ")).toContain(COPY.slice(6)));
    fireEvent.click(back());
    await waitFor(() => expect(screen.queryByText("The words of the copy.")).toBeNull());
    await waitFor(() => expect(row()).toHaveFocus());
    expect(standsOn()).toBe("sync");
  });

  it.each([
    ["without a node", null],
    ["with one", { id: RIVER_IDS.harborWalk, title: "week 1", lifecycle: "active" }],
  ])("%s, opened in the account of its drive, leads Back to its row there", async (_, node) => {
    const copy = { ...at(COPY).entry, node } as never;
    vi.mocked(filesReadonlyList).mockResolvedValue({ entries: [at(PLAN).entry, copy] } as never);
    vi.mocked(filesSyncOverview).mockResolvedValue(vmOf(COPY));
    const open = { domain, drive: "main", file: null, conflicts: true };
    const read = { ...NOT_READ, vm: vmOf(COPY) };
    const sync = syncVm(read, [], () => null, { versions: versionsWith([]), open });
    if (sync === null) throw new Error("no Sync");
    const LeafViewer = () => <p>The words of the copy.</p>;
    await inTheShell({ places: [sync], more: { files, LeafViewer } as never });
    act(() => requestRiverPlace("sync"));
    const account = await screen.findByRole("article");
    const row = () =>
      account.querySelector<HTMLElement>(
        `button[data-place-row$="${CSS.escape(COPY.slice("plans/".length))}"]`,
      );
    await waitFor(() => expect(row()).not.toBeNull());
    // A press gives a button no focus in a Mac's webview.
    fireEvent.click(row() as HTMLElement);
    await screen.findByText("The words of the copy.");
    fireEvent.click(back());
    await waitFor(() => expect(screen.queryByText("The words of the copy.")).toBeNull());
    await waitFor(() => expect(row()).toHaveFocus());
    expect(standsOn()).toBe("sync");
  });

  it("with a node is opened by the map only while it is what its row says", async () => {
    const link = nodeLink(domain, RIVER_IDS.harborWalk);
    vi.mocked(filesReadonlyList).mockResolvedValue({
      entries: [at(PLAN).entry, { ...at(COPY).entry, revision: "4" }],
    } as never);
    await stand({ LeafViewer: () => <p>The words of the copy.</p> }, link);
    const row = () =>
      document.querySelector<HTMLElement>(`[data-place-row$="${CSS.escape(COPY.slice(6))}"]`);
    fireEvent.doubleClick(row() as HTMLElement);
    await waitFor(() => expect(filesReadonlyList).toHaveBeenCalled());
    await settle(200);
    expect(screen.queryByText("The words of the copy.")).toBeNull();
    expect(standsOn()).toBe("sync");
    lies(PLAN, COPY);
    fireEvent.doubleClick(row() as HTMLElement);
    expect(await screen.findByText("The words of the copy.")).toBeInTheDocument();
  });
});
