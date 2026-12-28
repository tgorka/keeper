/** A file in two versions on the real stone of Sync: a copy goes by the map's own question, and not while it is the last one. */
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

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

import { filesReadonlyList } from "@/lib/ipc/client";
import { requestRiverPlace } from "@/lib/places/requested-place";
import { syncVm } from "@/lib/places/sync";
import { NOT_READ } from "@/lib/places/sync-state";
import { LAST_LEFT, versionsWith } from "@/lib/places/two-versions";
import { domainFixture, driveFixture, overviewFixture } from "@/test/drives-sync-fixture";
import { onAWideMap, standsOn } from "@/test/places-list-rig";
import { inTheShell } from "@/test/river-in-the-shell-rig";
import { back, crumbs } from "@/test/river-map-rig";
import { RIVER_DRIVES } from "../../../../dev/river-fixture";

onAWideMap();

const PLAN = "plans/week 1.md";
const COPY = "plans/week 1.sync-conflict-20261221-101500-mac2.md";
const [{ server, domain }] = RIVER_DRIVES;
const at = (path: string) => ({ path, entryId: `e:${path}`, link: null, atMs: 5 });
const lies = (...paths: string[]) =>
  vi.mocked(filesReadonlyList).mockResolvedValue({
    entries: paths.map((path) => ({ id: `e:${path}`, path, kind: "file" })),
  } as never);

const place = () => {
  const drives = [driveFixture("main", { conflicts: [COPY] })];
  const vm = { ...overviewFixture(domainFixture(domain, { drives })), server };
  const original = { title: "week 1.md", link: null, folderLink: null, entry: null };
  const originals = {
    [`${domain}/main/${PLAN}`]: { ...original, there: [at(PLAN), at(COPY)] },
  };
  const sync = syncVm({ ...NOT_READ, vm, originals }, [], () => null, {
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
const stand = async (more = {}) => {
  await inTheShell({ places: [place()], more: { files, ...more } as never });
  act(() => requestRiverPlace("sync"));
  return screen.findByRole("list", { name: "Sync entries" });
};
const dialog = () => screen.findByRole("dialog", { name: /^Delete/ });

beforeEach(() => void vi.clearAllMocks());

describe("a copy on the stone of Sync", () => {
  it("goes by the map's own question", async () => {
    lies(PLAN, COPY);
    const rows = await stand();
    expect(within(rows).getByText("The version that was on mac2")).toBeInTheDocument();
    fireEvent.click(within(rows).getByRole("button", { name: "Delete…" }));
    const asks = await dialog();
    await waitFor(() => expect(asks).toHaveTextContent(`Delete “${COPY}”?`));
    expect(files.delete).not.toHaveBeenCalled();
    fireEvent.click(within(asks).getByRole("button", { name: /^Delete/ }));
    await waitFor(() => expect(files.delete).toHaveBeenCalledExactlyOnceWith(domain, "main", COPY));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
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
});
