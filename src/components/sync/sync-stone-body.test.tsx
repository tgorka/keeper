/**
 * A drive opened on the Sync stone (all-in-river Epic 3, Story 3.3, E03-REQ-05), on the real stone and
 * with the real feed: all that the Sync view says of it, one reading of the overview, and the leads of
 * the stone's own rows.
 */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useStore } from "zustand";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  filesSyncOverview: vi.fn(),
  filesSyncNow: vi.fn(),
  filesSyncReveal: vi.fn(async () => undefined),
  graphSyncLine: vi.fn(),
  filesReadonlyList: vi.fn(),
  filesReadonlyRoots: vi.fn(async () => []),
  graphNodeOfEntry: vi.fn(async () => null),
  connectionsSubscribe: vi.fn(async () => "c1"),
  connectionsUnsubscribe: vi.fn(async () => undefined),
  frontendErrorReport: vi.fn(async () => undefined),
}));

import type { PlaceTarget } from "@/components/graph-journey/places/contract";
import { PlaceStone } from "@/components/graph-journey/places/place-stone";
import {
  filesReadonlyList,
  filesSyncNow,
  filesSyncOverview,
  filesSyncReveal,
  graphSyncLine,
} from "@/lib/ipc/client";
import type { DrivesSyncVm } from "@/lib/ipc/gen/DrivesSyncVm";
import type { WriteBackProblemVm } from "@/lib/ipc/gen/WriteBackProblemVm";
import { followedStore } from "@/lib/places/followed";
import { owe, owedStore } from "@/lib/places/owed-deletes";
import { publishedStore, showPlaces } from "@/lib/places/published";
import { CONFLICTS_LISTED, lookAgain, SYNC_EVERY_MS } from "@/lib/places/signals";
import { CONFLICTS_SHOWN, SyncPlace, syncDrill } from "@/lib/places/sync";
import { versionsWith } from "@/lib/places/two-versions";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import {
  domainFixture,
  driveFixture,
  overviewFixture,
  putFixture,
  queueFixture,
  versionThere,
} from "@/test/drives-sync-fixture";
import { SYNC_CONFLICT_LEAD_LEFT } from "./conflict-copies";
import { DRIVES_SYNC_REVEAL_LABEL } from "./drives-sync-panel";
import { AS_READ_LAST, SyncStoneBody } from "./sync-stone-body";

const overview = vi.mocked(filesSyncOverview);
const line = vi.mocked(graphSyncLine);
const NO_LINE = { waiting: 0, caption: null, locked: null };

const many = <T,>(n: number, make: (at: number) => T) =>
  Array.from({ length: n }, (_, at) => make(at));
const copyOf = (at: number) => `plans/plan-${at}.sync-conflict-20261221-1015${10 + at}-mac2.md`;
const problem = (path: string): WriteBackProblemVm => ({
  path,
  escaped: null,
  problem: "failed",
  sentence: "This file could not be sent. keeper tries again.",
});

/** 30 files wait, 8 were refused, 6 are in two versions and one goes up. */
const EVERYTHING = overviewFixture(
  domainFixture("tgdrive"),
  domainFixture("makidrive", {
    displayName: "Makidrive",
    queue: {
      ...queueFixture(
        ...many(30, (at) => putFixture("main", `scan-${at}.pdf`)),
        ...many(8, (at) => putFixture("main", `film-${at}.mov`, true)),
      ),
      sentence: "38 files wait to be sent (91 MB).",
    },
    drives: [
      driveFixture(
        "main",
        { conflicts: many(6, copyOf) },
        {
          upload: {
            path: "films/harbor.mov",
            done: 41,
            total: 100,
            percent: 41,
            sentence: "Uploading.",
          },
        },
      ),
    ],
  }),
);

/** The published place on the stone, as the map draws it. */
function Host({ onTarget }: { onTarget: (target: PlaceTarget) => void }) {
  const place = useStore(publishedStore, ({ places }) => places.find(({ id }) => id === "sync"));
  if (place === undefined) return null;
  return (
    <ul>
      <PlaceStone
        place={place}
        bounds={{ left: 400, top: 160, width: 615, height: 540 }}
        cutout="outcrop-water"
        onlyFresh={false}
        onOnlyFresh={() => {}}
        pin={null}
        returnedTo={null}
        onRow={onRow}
        onTarget={(target) => {
          onTarget(target);
          if (target.to === "elsewhere") target.run();
        }}
        driveOf={() => undefined}
      />
    </ul>
  );
}

const onTarget = vi.fn<(target: PlaceTarget) => void>();
const onRow = vi.fn<(id: string | null) => void>();
const rowOf = (id: string) =>
  document.querySelector<HTMLElement>(`[data-place-row="${CSS.escape(id)}"]`);

async function stand(vm: DrivesSyncVm = EVERYTHING) {
  overview.mockResolvedValue(vm);
  const view = render(
    <>
      <SyncPlace />
      <Host onTarget={onTarget} />
    </>,
  );
  await waitFor(() => expect(rowOf(`drive:${vm.domains[0].domain}/main`)).not.toBeNull());
  return view;
}
async function press(id: string, domain: string) {
  fireEvent.click(rowOf(id) as HTMLElement);
  return await screen.findByRole("article", { name: domain });
}
/** As a press on its row, which a list of this height may not draw. */
async function open(id: string, domain: string) {
  const rows = publishedStore.getState().places.find((place) => place.id === "sync")?.face.rows;
  const target = rows?.find((row) => row.id === id)?.target;
  act(() => {
    if (target?.to === "elsewhere") target.run();
  });
  return await screen.findByRole("article", { name: domain });
}

beforeEach(() => {
  // Its code comes once a map has drawn, and there is none here.
  followedStore.setState({ versions: versionsWith([]) });
  overview.mockReset();
  vi.mocked(filesSyncNow).mockReset();
  vi.mocked(filesSyncReveal).mockClear();
  vi.mocked(filesReadonlyList)
    .mockReset()
    .mockResolvedValue({ entries: [] } as never);
  line.mockReset().mockResolvedValue(NO_LINE);
  onTarget.mockReset();
  capabilitiesStore.setState({
    capabilities: { ...DEFAULT_CAPABILITIES, revealInFileManager: true },
    hydrated: true,
  });
  primaryViewStore.setState({ view: RIVER_VIEW });
  showPlaces(["sync"]);
});
afterEach(() => {
  owedStore.setState({}, true);
  vi.useRealTimers();
  showPlaces([]);
});

describe("a drive on the Sync stone", () => {
  it("says all that the view says of it, folded as there, and leaves the person on the map", async () => {
    await stand();
    const drive = await press("drive:makidrive/main", "Makidrive");
    expect(screen.getByText("Sync › makidrive")).toBeInTheDocument();
    expect(screen.queryByRole("article", { name: "tgdrive" })).toBeNull();
    expect(within(drive).getByText("38 files wait to be sent (91 MB).")).toBeInTheDocument();

    const waits = within(drive).getByRole("list", { name: "Waiting to be sent: Makidrive" });
    expect(within(waits).getAllByRole("listitem")).toHaveLength(5);
    fireEvent.click(within(drive).getByRole("button", { name: /^Show all 38/ }));
    expect(within(waits).getAllByRole("listitem")).toHaveLength(38);
    expect(within(waits).getAllByText(/The server refused it/)).toHaveLength(8);

    expect(
      within(drive).getByRole("progressbar", { name: "Upload: main (Makidrive)" }),
    ).toHaveAttribute("aria-valuenow", "41");
    fireEvent.click(within(drive).getByRole("button", { name: /^Show all 6/ }));
    const twice = within(drive).getByRole("list", { name: /two versions|Conflict/i });
    // Each of the six with its copy under it.
    expect(within(twice).getAllByRole("listitem")).toHaveLength(12);

    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
    expect(screen.queryByRole("button", { name: /Open Sync/ })).toBeNull();
  });

  it("opens from every row that is not a file in two versions, and comes back to that row", async () => {
    const files = overviewFixture(
      domainFixture("makidrive", {
        displayName: "Makidrive",
        drives: [
          driveFixture("main", {
            conflicts: many(CONFLICTS_LISTED + 3, copyOf),
            problems: many(CONFLICTS_LISTED + 2, (at) => problem(`raw/shot-${at}.tiff`)),
          }),
        ],
      }),
    );
    await stand(files);
    // jsdom draws only what a list of its height holds: what a row does is asked of the place.
    const rows = publishedStore.getState().places.find(({ id }) => id === "sync")?.face.rows ?? [];
    const leading = rows.filter(({ target }) => target?.to === "elsewhere");
    expect(leading.map(({ id }) => id)).toEqual([
      "drive:makidrive/main",
      // Not looked up yet, these lead to Files as before.
      ...many(CONFLICTS_SHOWN, (at) => `conflict:makidrive/main/plans/plan-${22 - at}.md`),
      "conflicts:makidrive/main",
      ...many(CONFLICTS_LISTED, (at) => `sync:refused:makidrive:main:raw/shot-${at}.tiff`),
      "refused:makidrive/main",
    ]);
    const { title } = rows.find(({ id }) => id === "conflicts:makidrive/main") ?? {};
    expect(title).toBe("20 more files in two versions");

    await press("drive:makidrive/main", "Makidrive");
    expect(screen.getByRole("button", { name: "All drives" })).toHaveFocus();
    fireEvent.click(screen.getByRole("button", { name: "All drives" }));
    expect(screen.queryByRole("article")).toBeNull();
    expect(rowOf("drive:makidrive/main")).toHaveFocus();
    for (const id of ["conflicts:makidrive/main", "refused:makidrive/main"]) {
      expect(await open(id, "Makidrive")).toBeInTheDocument();
      act(() => syncDrill.back());
    }
  });

  it("brings the file that was not sent into sight, though its list is folded", async () => {
    await stand();
    const drive = await press("sync:refused:put-film-3.mov", "Makidrive");
    const shown = drive.querySelector("[data-shown]");
    expect(shown).toHaveTextContent("main: film-3.mov");
    expect(shown).toHaveFocus();
    // The 34th of 38: what comes after it stays folded.
    expect(within(drive).getByRole("button", { name: /^Show all 38/ })).toBeInTheDocument();
  });

  it("brings one that its folder could not send into sight, and the drive among several of a domain", async () => {
    const two = overviewFixture(
      domainFixture("makidrive", {
        displayName: "Makidrive",
        drives: [
          driveFixture("main"),
          driveFixture("archive", { problems: many(9, (at) => problem(`shot-${at}.tiff`)) }),
        ],
      }),
    );
    await stand(two);
    const drive = await press("sync:refused:makidrive:archive:shot-7.tiff", "Makidrive");
    expect(drive.querySelector("[data-shown]")).toHaveTextContent("shot-7.tiff");
    act(() => syncDrill.back());
    await press("drive:makidrive/archive", "Makidrive");
    expect(screen.getByText("Sync › makidrive, archive")).toBeInTheDocument();
    expect(screen.getByRole("region", { name: "archive (Makidrive)" })).toHaveFocus();
  });

  it("syncs that domain alone and says there what came of it", async () => {
    await stand();
    const drive = await press("drive:makidrive/main", "Makidrive");
    vi.mocked(filesSyncNow).mockResolvedValue({
      domain: "makidrive",
      sent: 2,
      waiting: 0,
      refused: 0,
      dropped: 0,
      sentence: "Sent 2 waiting files.",
    });
    const reads = overview.mock.calls.length;
    fireEvent.click(within(drive).getByRole("button", { name: "Sync now: Makidrive" }));
    expect(await within(drive).findByText("Sent 2 waiting files.")).toBeInTheDocument();
    expect(vi.mocked(filesSyncNow).mock.calls).toEqual([["makidrive"]]);
    // The stone's own reading is brought up by it.
    await waitFor(() => expect(overview.mock.calls.length).toBe(reads + 1));
  });

  it("opens its folder where the device has a file manager, and has no button where it has none", async () => {
    const reveal = `${DRIVES_SYNC_REVEAL_LABEL}: main (Makidrive)`;
    await stand();
    const drive = await press("drive:makidrive/main", "Makidrive");
    fireEvent.click(within(drive).getByRole("button", { name: reveal }));
    expect(filesSyncReveal).toHaveBeenCalledExactlyOnceWith("makidrive", "main");
    act(() => capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES }));
    expect(within(drive).queryByRole("button", { name: reveal })).toBeNull();
  });

  it("says over a copy whose file is gone that it is what is left, and nothing of deleting it", async () => {
    const copy = "slip/plan.sync-conflict-20261221-101510-mac2.md";
    vi.mocked(filesReadonlyList).mockResolvedValue({
      entries: [versionThere(copy).entry],
    } as never);
    const drives = [driveFixture("main", { conflicts: [copy] })];
    await stand(overviewFixture(domainFixture("makidrive", { displayName: "Makidrive", drives })));
    const drive = await press("drive:makidrive/main", "Makidrive");
    expect(await within(drive).findByText(SYNC_CONFLICT_LEAD_LEFT)).toBeInTheDocument();
    expect(within(drive).queryByText(/delete/i)).toBeNull();
    expect(within(drive).getByText("Not here any more, in slip")).toBeInTheDocument();
  });

  it("says of a copy whose delete was sent that the answer is owed, until the drive has it no more", async () => {
    const [plan, copy] = ["jetty/plan.md", "jetty/plan.sync-conflict-20261221-101510-mac2.md"];
    const lies = (...paths: string[]) =>
      vi.mocked(filesReadonlyList).mockResolvedValue({
        entries: paths.map((path) => versionThere(path).entry),
      } as never);
    lies(plan, copy);
    const vm = (...conflicts: string[]) =>
      overviewFixture(
        domainFixture("makidrive", {
          displayName: "Makidrive",
          drives: [driveFixture("main", { conflicts })],
        }),
      );
    await stand(vm(copy));
    const drive = await press("drive:makidrive/main", "Makidrive");
    await within(drive).findByRole("button", { name: /^Delete… The version that was on mac2/ });
    const { entry } = versionThere(copy);
    const sent = { server: "https://hq.example.org", domain: "makidrive", entry };
    act(() => owe(sent, "asked", () => {}));
    expect(within(drive).getByText("Asked to be deleted, no answer yet")).toBeInTheDocument();
    expect(within(drive).queryByRole("button", { name: /^(Delete…|Compare) / })).toBeNull();
    // The receipt came before the row went.
    act(() => owe(sent, "deleted", () => {}));
    expect(within(drive).getByText(/^Deleted, and goes from this list/)).toBeInTheDocument();
    lies(plan);
    overview.mockResolvedValue(vm());
    await act(() => lookAgain(`makidrive/main/${plan}`));
    expect(within(drive).queryByText("The version that was on mac2")).toBeNull();
  });

  it("hears of a sent delete by itself, also where what else redraws the stone did not load", async () => {
    const [plan, copy] = ["mole/plan.md", "mole/plan.sync-conflict-20261221-101510-mac2.md"];
    const entries = [plan, copy].map((path) => versionThere(path).entry);
    vi.mocked(filesReadonlyList).mockResolvedValue({ entries } as never);
    const drives = [driveFixture("main", { conflicts: [copy] })];
    overview.mockResolvedValue(overviewFixture(domainFixture("makidrive", { drives })));
    render(<SyncStoneBody bodyKey="makidrive" onTarget={() => {}} />);
    await screen.findByRole("button", { name: /^Delete… The version that was on mac2/ });
    const entry = entries[1];
    const sent = { server: "https://hq.example.org", domain: "makidrive", entry };
    act(() => owe(sent, "deleted", () => {}));
    expect(screen.getByText(/^Deleted, and goes from this list/)).toBeInTheDocument();
  });

  it("leads from a file in two versions where its row on the list leads", async () => {
    // In a folder of its own: where an original lies stays known from one test to the next.
    const copy = "wharf/plan.sync-conflict-20261221-101510-mac2.md";
    vi.mocked(filesReadonlyList).mockResolvedValue({
      entries: [
        versionThere("wharf/plan.md", {
          node: {
            id: "n-plan",
            title: "Plan",
            lifecycle: "active",
            kind: "Resource",
            titleGenerated: false,
          },
        }).entry,
        versionThere(copy).entry,
      ],
    } as never);
    await stand(
      overviewFixture(
        domainFixture("makidrive", {
          displayName: "Makidrive",
          drives: [driveFixture("main", { conflicts: [copy] })],
        }),
      ),
    );
    const file = { to: "file", link: "keeper://d/makidrive/node/n-plan" };
    const id = "conflict:makidrive/main/wharf/plan.md";
    const onTheList = () =>
      publishedStore
        .getState()
        .places.find((place) => place.id === "sync")
        ?.face.rows.filter((row) => row.id.startsWith(id)) ?? [];
    await waitFor(() => expect(onTheList()[0]?.target).toMatchObject(file));
    const listed = onTheList();
    expect(listed.map(({ title }) => title)).toEqual(["Plan", "The version that was on mac2"]);
    const drive = await press("drive:makidrive/main", "Makidrive");
    onTarget.mockClear();
    fireEvent.click(within(drive).getByRole("button", { name: /^Plan/ }));
    expect(onTarget).toHaveBeenCalledExactlyOnceWith(expect.objectContaining(file));
    // The map gives the focus back to the row it left through.
    expect(onRow).toHaveBeenLastCalledWith(id);
    // The copy has what its row on the list has: to open it, to compare it, and the map's question before it goes.
    const its = within(drive).getByRole("list", { name: "Versions of Plan" });
    onTarget.mockClear();
    fireEvent.click(
      within(its).getByRole("button", { name: /^Compare The version that was on mac2/ }),
    );
    fireEvent.click(
      within(its).getByRole("button", { name: /^Delete… The version that was on mac2/ }),
    );
    expect(onTarget.mock.calls.map(([target]) => target.to)).toEqual(["open", "delete"]);
    expect(onTarget.mock.calls[0][0]).toEqual(listed[1].acts?.[0].target);
  });

  it("says why a copy of a drive that is only read stays", async () => {
    const copy = "quay/plan.sync-conflict-20261221-101510-mac2.md";
    vi.mocked(filesReadonlyList).mockResolvedValue({
      entries: ["quay/plan.md", copy].map((path) => versionThere(path).entry),
    } as never);
    const only = "Read-only copy of its git repository.";
    await stand(
      overviewFixture(
        domainFixture("makidrive", {
          displayName: "Makidrive",
          writable: false,
          writesSentence: only,
          drives: [driveFixture("main", { conflicts: [copy] })],
        }),
      ),
    );
    const drive = await press("drive:makidrive/main", "Makidrive");
    const gone = await within(drive).findByRole("button", { name: /^Delete…/ });
    onTarget.mockClear();
    fireEvent.click(gone);
    expect(await within(drive).findByRole("alert")).toHaveTextContent(only);
    expect(onTarget).not.toHaveBeenCalled();
  });

  it("has all of them in sight for whoever asked for the rest", async () => {
    const conflicts = many(8, copyOf);
    vi.mocked(filesReadonlyList).mockResolvedValue({ entries: [] } as never);
    const vm = overviewFixture(
      domainFixture("makidrive", {
        displayName: "Makidrive",
        drives: [driveFixture("main", { conflicts })],
      }),
    );
    await stand(vm);
    const files = (drive: HTMLElement) =>
      within(within(drive).getByRole("list", { name: /^Conflict copies/ })).getAllByRole("list")
        .length;
    const folded = await open("drive:makidrive/main", "Makidrive");
    expect(files(folded)).toBe(5);
    fireEvent.click(within(folded).getByRole("button", { name: /^Show all 8/ }));
    expect(files(folded)).toBe(8);
    act(() => syncDrill.back());
    const seen = vi.mocked(Element.prototype.scrollIntoView);
    seen.mockClear();
    const rest = await open("conflicts:makidrive/main", "Makidrive");
    expect(files(rest)).toBe(8);
    expect(rest.querySelector("[data-shown]")).toHaveTextContent("Conflict copies");
    // The account begins with what waits to be sent: they are brought into sight, and have the focus.
    expect(seen.mock.contexts).toEqual([rest.querySelector("[data-shown]")]);
    expect(rest.querySelector("[data-shown]")).toHaveFocus();
  });
});

describe("one reading of the overview", () => {
  beforeEach(() => void vi.useFakeTimers({ shouldAdvanceTime: true }));
  const later = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));

  it("asks no more often with a drive open than without", async () => {
    await stand();
    await press("drive:makidrive/main", "Makidrive");
    const before = overview.mock.calls.length;
    await later(SYNC_EVERY_MS * 4);
    expect(overview.mock.calls.length - before).toBe(4);
  });

  it("keeps the last answer and says so while the overview cannot be read", async () => {
    await stand();
    const drive = await press("drive:makidrive/main", "Makidrive");
    overview.mockRejectedValue({ code: "internal", message: "The store is locked." });
    await later(SYNC_EVERY_MS);
    expect(await screen.findByText(`The store is locked. ${AS_READ_LAST}`)).toHaveAttribute(
      "role",
      "alert",
    );
    expect(within(drive).getByText("38 files wait to be sent (91 MB).")).toBeInTheDocument();
    overview.mockResolvedValue(EVERYTHING);
    await later(SYNC_EVERY_MS);
    expect(screen.queryByText(new RegExp(AS_READ_LAST))).toBeNull();
  });

  it("reads the line of the graph's edits with each answer, though the overview says the same", async () => {
    await stand();
    const drive = await press("drive:makidrive/main", "Makidrive");
    line.mockResolvedValue({ waiting: 2, caption: "2 graph edits waiting to sync", locked: null });
    await later(SYNC_EVERY_MS);
    expect(await within(drive).findByText("2 graph edits waiting to sync")).toBeInTheDocument();
  });

  it("looks up every file in two versions of the open drive, and of no other", async () => {
    const more = CONFLICTS_LISTED + 4;
    const conflicts = many(more, (at) => `d${at}/a.sync-conflict-20261221-101510-mac2.md`);
    await stand(
      overviewFixture(
        domainFixture("tgdrive", { drives: [driveFixture("main", { conflicts })] }),
        domainFixture("makidrive", { displayName: "Makidrive" }),
      ),
    );
    // The folders of the files; the drive's own is asked for the node of a folder.
    const listed = () =>
      new Set(
        vi
          .mocked(filesReadonlyList)
          .mock.calls.map(([, , folder]) => folder)
          .filter((folder) => folder !== ""),
      ).size;
    await waitFor(() => expect(listed()).toBe(CONFLICTS_LISTED));
    await open("drive:makidrive/main", "Makidrive");
    await later(SYNC_EVERY_MS);
    expect(listed()).toBe(CONFLICTS_LISTED);
    act(() => syncDrill.back());
    await open("drive:tgdrive/main", "tgdrive");
    await waitFor(() => expect(listed()).toBe(more));
  });
});

describe("what stands open is forgotten", () => {
  it("as its drive goes, and as the person leaves the stone", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const view = await stand();
    await press("drive:makidrive/main", "Makidrive");
    overview.mockResolvedValue(overviewFixture(domainFixture("tgdrive")));
    await act(() => vi.advanceTimersByTimeAsync(SYNC_EVERY_MS));
    await waitFor(() => expect(rowOf("drive:tgdrive/main")).not.toBeNull());
    expect(screen.queryByRole("article")).toBeNull();
    expect(syncDrill.store.getState().at).toBeNull();

    await press("drive:tgdrive/main", "tgdrive");
    view.unmount();
    await act(async () => {});
    expect(syncDrill.store.getState()).toEqual({ at: null, returnTo: null });
  });

  it("shows NotRead with Try again when domain is missing and overview failed", async () => {
    const { syncSignal } = await import("@/lib/places/signals");
    overview.mockRejectedValueOnce(new Error("offline"));
    const stop = syncSignal.subscribe(() => {});
    await waitFor(() => expect(syncSignal.get().failed).not.toBeNull());
    render(<SyncStoneBody bodyKey="tgdrive" onTarget={() => {}} />);
    expect(screen.getByRole("alert")).toHaveTextContent("This drive could not be read.");
    overview.mockResolvedValueOnce(overviewFixture(domainFixture("tgdrive")));
    fireEvent.click(screen.getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(overview).toHaveBeenCalledTimes(2));
    stop();
  });
});
