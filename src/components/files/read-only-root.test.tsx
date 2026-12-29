import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { DOWNLOAD_LABEL, LOCAL_VIRTUAL_TEXT, PIN_LABEL } from "@/components/files/local-state";
import {
  CHOOSE_FOLDER_LABEL,
  READ_ONLY_BADGE,
  READ_ONLY_CLOSE_LABEL,
  READ_ONLY_LOAD_MORE_LABEL,
  READ_ONLY_ROW_TESTID,
  READ_ONLY_UP_LABEL,
  READ_ONLY_VERSIONS_LABEL,
  ReadOnlyRootBrowser,
  ReadOnlyRootsSection,
  readOnlyAsOfText,
  TWO_TEXTS_LABEL,
} from "@/components/files/read-only-root";
import RoomOverRiver, { type RoomHandle } from "@/components/room/room";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import { filesReadonlyListAll } from "@/lib/files-list-all";
import type { ReadOnlyEntryVm, ReadOnlyListingVm, ReadOnlyRootVm } from "@/lib/ipc/client";
import type { DriveCardVm } from "@/lib/ipc/gen/DriveCardVm";
import type { GraphDomainsVm } from "@/lib/ipc/gen/GraphDomainsVm";
import type { LocalState } from "@/lib/ipc/gen/LocalState";
import { filesTargetStore } from "@/lib/stores/files-target";
import { leafDraftsStore } from "@/lib/stores/leaf-drafts";

const REASON =
  "This drive is a read-only copy of its git repository. " +
  "Change it in the git-synced folder; the copy follows on its next update.";
const STALE =
  "This copy may be out of date: it has not been updated from git for more than two days.";
const FAILED =
  "The last update from git failed; this copy shows the drive as of its last good update.";

const AS_OF_MS = 1_764_000_000_000;

const VIRTUAL_LOCAL: LocalState = {
  state: { kind: "virtual" },
  pinned: "none",
  releaseAtMs: null,
  arriving: false,
};

function card(domain: string, drive: string): DriveCardVm {
  return {
    domain,
    drive,
    folder: null,
    mode: null,
    modeSentence: null,
    materialized: 0,
    materializedBytes: 0,
    pinned: 0,
    warning: null,
    error: null,
    writeBack: null,
  };
}

const TREE: Record<string, ReadOnlyEntryVm[]> = {
  "": [
    {
      id: "e-photos",
      name: "Photos",
      path: "Photos",
      revision: "1",
      kind: "folder",
      size: null,
      mediaType: null,
      mtimeMs: null,
      local: VIRTUAL_LOCAL,
      node: null,
      tags: [],
    },
    {
      id: "e-notes",
      name: "notes.txt",
      path: "notes.txt",
      revision: "1",
      kind: "file",
      size: null,
      mediaType: "text/plain",
      mtimeMs: null,
      local: VIRTUAL_LOCAL,
      node: null,
      tags: [],
    },
  ],
  Photos: [
    {
      id: "e-beach",
      name: "beach.jpg",
      path: "Photos/beach.jpg",
      revision: "1",
      kind: "image",
      size: null,
      mediaType: "image/jpeg",
      mtimeMs: null,
      local: VIRTUAL_LOCAL,
      node: null,
      tags: [],
    },
  ],
};

function root(freshness: ReadOnlyRootVm["freshness"]): ReadOnlyRootVm {
  return {
    domain: "tgdrive",
    drive: "tgdrive",
    label: "tgdrive · tgdrive · read-only copy",
    rootId: "root-tgdrive",
    write: {
      writable: false,
      reason: REASON,
    },
    freshness,
  };
}

function makeListing(domain: string, drive: string, path: string): ReadOnlyListingVm {
  return {
    domain,
    drive,
    label: `${domain} · ${drive} · read-only copy`,
    path,
    entries: TREE[path] ?? [],
    write: {
      writable: false,
      reason: REASON,
    },
    folderLocal: VIRTUAL_LOCAL,
    collection: null,
    editId: null,
    queued: null,
    pickUpload: false,
    dropUpload: false,
    empty: (TREE[path] ?? []).length === 0 ? "This folder is empty." : null,
    deleteDrive: false,
    card: card(domain, drive),
  };
}

const filesReadonlyRoots = vi.fn(async (): Promise<ReadOnlyRootVm[]> => []);
const filesReadonlyList = vi.fn(
  async (
    domain: string,
    drive: string,
    path: string,
    _page?: { after?: string; limit?: number },
  ): Promise<ReadOnlyListingVm> => makeListing(domain, drive, path),
);
const filesReadonlyGet = vi.fn(async (_domain: string, _entryId: string): Promise<void> => {});
const filesPin = vi.fn(async (_domain: string, _drive: string, _path: string): Promise<void> => {});

const graphDomains = vi.fn(async (): Promise<GraphDomainsVm> => ({ domains: [], sentence: null }));
vi.mock("@/lib/ipc/client", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/ipc/client")>();
  return {
    ...actual,
    filesReadonlyRoots: () => filesReadonlyRoots(),
    filesReadonlyList: (...asked: [string, string, string, { after?: string; limit?: number }?]) =>
      filesReadonlyList(...asked),
    filesReadonlyGet: (...asked: [string, string]) => filesReadonlyGet(...asked),
    filesPin: (d: string, r: string, p: string) => filesPin(d, r, p),
    graphDomains: () => graphDomains(),
  };
});

function assertNoWriteControls(allowedNames: readonly string[]): void {
  expect(
    screen.queryByRole("button", {
      name: /rename|move|delete|new|upload|save|edit|create|trash/i,
    }),
  ).toBeNull();
  expect(screen.queryByRole("textbox")).toBeNull();

  const buttons = screen.getAllByRole("button");
  expect(buttons.length).toBeGreaterThan(0);
  for (const button of buttons) {
    const accessibleName = (button.getAttribute("aria-label") ?? button.textContent ?? "").trim();
    const matched = allowedNames.some((allowed) => accessibleName.includes(allowed));
    expect(matched).toBe(true);
  }
}

describe("118.4 — the read-only root (AC5, AC3)", () => {
  beforeEach(() => {
    filesReadonlyRoots.mockReset();
    filesReadonlyRoots.mockImplementation(async () => []);
    filesReadonlyList.mockReset();
    filesReadonlyList.mockImplementation(async (domain: string, drive: string, path: string) =>
      makeListing(domain, drive, path),
    );
    filesReadonlyGet.mockReset();
    filesReadonlyGet.mockImplementation(async (_domain: string, _entryId: string) => {});
    graphDomains.mockReset();
    graphDomains.mockRejectedValue({ code: "unsupported", message: "no graph in this build" });
  });

  afterEach(() => {
    cleanup();
  });

  it("shows the label, the badge, the as-of time and Rust's reason", async () => {
    const expectedAsOf = readOnlyAsOfText(AS_OF_MS);
    expect(expectedAsOf).not.toBeNull();
    // UX-DR-E118-1: the "as of" time is the time of the git commit the copy holds.
    expect(expectedAsOf).toMatch(/^As of the git commit of .+/);

    render(
      <ReadOnlyRootsSection
        roots={[root({ asOfMs: AS_OF_MS, state: "current", sentence: null })]}
      />,
    );

    const summary = screen.getByTestId("files-read-only-summary");
    expect(screen.getByText("tgdrive · tgdrive · read-only copy")).toBeTruthy();
    expect(screen.getByText(READ_ONLY_BADGE)).toBeTruthy();
    if (expectedAsOf !== null) {
      expect(screen.getByText(expectedAsOf)).toBeTruthy();
    }
    expect(screen.getByText(REASON)).toBeTruthy();
    expect(within(summary).queryByRole("status")).toBeNull();

    await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-photos`);
  });

  it("shows a file and the text from outside beside it as one row (E12-REQ-12)", async () => {
    const [, notes] = TREE[""];
    filesReadonlyList.mockImplementation(async (domain, drive, path) => ({
      ...makeListing(domain, drive, path),
      entries: [notes, { ...notes, id: "e-plan", name: "Plan.md", outside: "e-plan-outside" }],
    }));
    render(
      <ReadOnlyRootsSection roots={[root({ asOfMs: null, state: "current", sentence: null })]} />,
    );
    const pair = await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-plan`);
    expect(pair).toHaveTextContent(`Plan.md${TWO_TEXTS_LABEL}`);
    expect(screen.getByTestId(`${READ_ONLY_ROW_TESTID}-e-notes`)).toHaveTextContent(/^notes.txt$/);
    expect(screen.queryByText("Plan.outside.md")).toBeNull();
  });

  it("says the copy is stale, or that its last update failed, in Rust's words", async () => {
    const { rerender } = render(
      <ReadOnlyRootsSection
        roots={[root({ asOfMs: AS_OF_MS, state: "current", sentence: null })]}
      />,
    );
    await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-photos`);

    rerender(
      <ReadOnlyRootsSection
        roots={[root({ asOfMs: AS_OF_MS, state: "stale", sentence: STALE })]}
      />,
    );
    const summary = screen.getByTestId("files-read-only-summary");
    const staleStatus = await within(summary).findByRole("status");
    const staleSentence = await within(summary).findByText(STALE);
    expect(staleStatus.contains(staleSentence)).toBe(true);

    rerender(
      <ReadOnlyRootsSection
        roots={[root({ asOfMs: AS_OF_MS, state: "failed", sentence: FAILED })]}
      />,
    );
    const failedStatus = await within(summary).findByRole("status");
    const failedSentence = await within(summary).findByText(FAILED);
    expect(failedStatus.contains(failedSentence)).toBe(true);
  });

  it("offers no write control anywhere", async () => {
    render(
      <ReadOnlyRootsSection
        roots={[root({ asOfMs: AS_OF_MS, state: "current", sentence: null })]}
      />,
    );
    // 119.1's controls act on this device only (a folder here, a pin, a
    // download); none of them writes the drive.
    const local = [CHOOSE_FOLDER_LABEL, PIN_LABEL, DOWNLOAD_LABEL];

    const photosRow = await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-photos`);
    assertNoWriteControls([
      "Photos",
      "notes.txt",
      READ_ONLY_UP_LABEL,
      READ_ONLY_CLOSE_LABEL,
      ...local,
    ]);

    fireEvent.click(photosRow);
    await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-beach`);
    assertNoWriteControls(["beach.jpg", READ_ONLY_UP_LABEL, READ_ONLY_CLOSE_LABEL, ...local]);
  });

  it("shows each file's state on this device and pins a folder (119.1)", async () => {
    render(
      <ReadOnlyRootBrowser root={root({ asOfMs: AS_OF_MS, state: "current", sentence: null })} />,
    );
    const notesRow = await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-notes`);
    const row = notesRow.closest("li");
    expect(row).not.toBeNull();
    expect(within(row as HTMLElement).getByText(LOCAL_VIRTUAL_TEXT)).toBeTruthy();
    const photos = screen.getByTestId(`${READ_ONLY_ROW_TESTID}-e-photos`).closest("li");
    fireEvent.click(within(photos as HTMLElement).getByRole("button", { name: PIN_LABEL }));
    await waitFor(() => expect(filesPin).toHaveBeenCalledWith("tgdrive", "tgdrive", "Photos"));
  });

  it("browses a folder and back, from Rust's paths", async () => {
    render(
      <ReadOnlyRootBrowser root={root({ asOfMs: AS_OF_MS, state: "current", sentence: null })} />,
    );

    const photosRow = await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-photos`);
    expect(filesReadonlyList).toHaveBeenCalledWith("tgdrive", "tgdrive", "");

    fireEvent.click(photosRow);
    await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-beach`);
    expect(filesReadonlyList).toHaveBeenCalledWith("tgdrive", "tgdrive", "Photos");

    fireEvent.click(screen.getByRole("button", { name: READ_ONLY_UP_LABEL }));
    await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-photos`);
    await waitFor(() => {
      expect(filesReadonlyList).toHaveBeenLastCalledWith("tgdrive", "tgdrive", "");
    });
  });

  it("opens a file through the cache, then shows it from keeper-hq-file://", async () => {
    render(
      <ReadOnlyRootBrowser root={root({ asOfMs: AS_OF_MS, state: "current", sentence: null })} />,
    );

    const photosRow = await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-photos`);
    fireEvent.click(photosRow);

    const beachRow = await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-beach`);
    fireEvent.click(beachRow);

    await waitFor(() => {
      expect(filesReadonlyGet).toHaveBeenCalledWith("tgdrive", "e-beach");
    });

    const viewer = await screen.findByTestId("files-read-only-viewer");
    await waitFor(() => {
      const img = viewer.querySelector("img");
      expect(img).not.toBeNull();
      expect(img?.getAttribute("src")).toBe("keeper-hq-file://file/tgdrive/e-beach");
    });

    fireEvent.click(screen.getByRole("button", { name: READ_ONLY_CLOSE_LABEL }));

    await waitFor(() => {
      expect(screen.queryByTestId("files-read-only-viewer")).toBeNull();
    });
    expect(await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-beach`)).toBeTruthy();
  });

  /** graph-modules E09 S1: the list every file of a drive has, without Restore in a read-only copy. */
  it("shows the versions of the file it opened", async () => {
    const version = {
      event_id: "ev",
      by: "ana",
      origin: "human",
      size: 2_048,
      at_ms: AS_OF_MS,
    };
    const call = vi.fn(async (operation: string) =>
      operation === "app.domains"
        ? { domains: [{ domain: "tgdrive", server: "https://hq.example" }] }
        : {
            entry: { id: "e-beach" },
            versions: [
              { ...version, revision: "2", change: "changed", content_id: "sha256:2" },
              { ...version, revision: "1", change: "created", content_id: "sha256:1" },
            ],
            next: null,
            newest: "2",
          },
    );
    resetCoreClientForTest({ call } as unknown as CoreClient);
    render(
      <ReadOnlyRootBrowser root={root({ asOfMs: AS_OF_MS, state: "current", sentence: null })} />,
    );
    fireEvent.click(await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-photos`));
    fireEvent.click(await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-beach`));
    fireEvent.click(await screen.findByRole("button", { name: READ_ONLY_VERSIONS_LABEL }));
    const list = await screen.findByRole("region", { name: "Versions" });
    const rows = await within(list).findAllByRole("listitem");
    expect(rows).toHaveLength(2);
    fireEvent.click(within(rows[1]).getByRole("button"));
    const shown = await screen.findByRole("region", { name: /^The version of/ });
    await waitFor(() =>
      expect(shown.querySelector("img")?.getAttribute("src")).toBe(
        "keeper-hq-file://file/tgdrive/e-beach/1",
      ),
    );
    expect(filesReadonlyGet).toHaveBeenLastCalledWith("tgdrive", "e-beach", "1");
    expect(screen.queryByRole("button", { name: "Restore this version" })).toBeNull();
    resetCoreClientForTest();
  });

  it("reads the file again after a version of it was put back", async () => {
    const version = { by: "ana", origin: "human", size: 2_048, at_ms: AS_OF_MS };
    const call = vi.fn(async (operation: string) => {
      if (operation === "app.domains") {
        return { domains: [{ domain: "tgdrive", server: "https://hq.example" }] };
      }
      if (operation === "files.restore") return { outcome: "restored" };
      const versions = [
        { ...version, event_id: "b", revision: "2", change: "changed", content_id: "sha256:2" },
        { ...version, event_id: "a", revision: "1", change: "created", content_id: "sha256:1" },
      ];
      return { entry: { id: "e-beach" }, versions, next: null, newest: "2" };
    });
    resetCoreClientForTest({ call } as unknown as CoreClient);
    const write = { writable: true, reason: null };
    const listed = filesReadonlyList.getMockImplementation();
    filesReadonlyList.mockImplementation(async (...asked) => {
      const listing = await listed?.(...asked);
      if (listing === undefined) throw new Error("no listing");
      return { ...listing, write };
    });
    const current = root({ asOfMs: AS_OF_MS, state: "current", sentence: null });
    render(<ReadOnlyRootBrowser root={{ ...current, write }} />);
    fireEvent.click(await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-photos`));
    fireEvent.click(await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-beach`));
    fireEvent.click(await screen.findByRole("button", { name: READ_ONLY_VERSIONS_LABEL }));
    const list = await screen.findByRole("region", { name: "Versions" });
    const rows = await within(list).findAllByRole("listitem");
    fireEvent.click(within(rows[1]).getByRole("button"));
    fireEvent.click(await screen.findByRole("button", { name: "Restore this version" }));
    fireEvent.click(screen.getByRole("button", { name: "Restore: press again" }));
    // Its bytes come first, then another address, which no memory of the webview answers.
    await waitFor(() =>
      expect(
        screen.getByTestId("files-read-only-viewer").querySelector("img")?.getAttribute("src"),
      ).toBe("keeper-hq-file://file/tgdrive/e-beach?v=1"),
    );
    expect(filesReadonlyGet).toHaveBeenLastCalledWith("tgdrive", "e-beach");
    expect(call).toHaveBeenCalledWith("files.restore", {
      target: { domain: "tgdrive", server: "https://hq.example" },
      entry: "e-beach",
      revision: "1",
      over: "2",
    });
    expect(within(list).getByText(/^Restored as the newest version/)).toBeInTheDocument();
    resetCoreClientForTest();
  });

  it("a failed fetch shows its sentence and opens nothing", async () => {
    filesReadonlyGet.mockRejectedValueOnce({
      code: "internal",
      message: "store unavailable",
      accountId: null,
      retriable: true,
    });

    render(
      <ReadOnlyRootBrowser root={root({ asOfMs: AS_OF_MS, state: "current", sentence: null })} />,
    );

    const photosRow = await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-photos`);
    fireEvent.click(photosRow);

    const beachRow = await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-beach`);
    fireEvent.click(beachRow);

    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("store unavailable");
    expect(screen.queryByTestId("files-read-only-viewer")).toBeNull();
  });

  it("moves focus to the record's target after entering a folder, going up, opening and closing a file", async () => {
    render(
      <ReadOnlyRootBrowser root={root({ asOfMs: AS_OF_MS, state: "current", sentence: null })} />,
    );

    const photosRow = await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-photos`);
    photosRow.focus();
    fireEvent.click(photosRow);
    const up = await screen.findByRole("button", { name: READ_ONLY_UP_LABEL });
    await waitFor(() => expect(document.activeElement).toBe(up));

    const beachRow = await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-beach`);
    beachRow.focus();
    fireEvent.click(beachRow);
    const close = await screen.findByRole("button", { name: READ_ONLY_CLOSE_LABEL });
    await waitFor(() => expect(document.activeElement).toBe(close));

    fireEvent.click(close);
    await waitFor(() =>
      expect(document.activeElement).toBe(screen.getByTestId(`${READ_ONLY_ROW_TESTID}-e-beach`)),
    );

    fireEvent.click(screen.getByRole("button", { name: READ_ONLY_UP_LABEL }));
    await waitFor(() =>
      expect(document.activeElement).toBe(screen.getByTestId(`${READ_ONLY_ROW_TESTID}-e-photos`)),
    );
  });

  it("gives 'Up one folder' and 'Close file' a 44 px minimum height", async () => {
    render(
      <ReadOnlyRootBrowser root={root({ asOfMs: AS_OF_MS, state: "current", sentence: null })} />,
    );

    fireEvent.click(await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-photos`));
    const up = await screen.findByRole("button", { name: READ_ONLY_UP_LABEL });
    expect(up.className.split(/\s+/)).toContain("min-h-11");

    fireEvent.click(await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-beach`));
    const close = await screen.findByRole("button", { name: READ_ONLY_CLOSE_LABEL });
    expect(close.className.split(/\s+/)).toContain("min-h-11");
  });

  it("an empty list of roots renders nothing", () => {
    const { container } = render(<ReadOnlyRootsSection roots={[]} />);
    expect(container.firstChild).toBeNull();
    expect(container.innerHTML).toBe("");
    expect(filesReadonlyList).not.toHaveBeenCalled();
  });

  it("loads additional pages with Load more without losing earlier entries", async () => {
    const [, notes] = TREE[""];
    const pageTwoEntry: ReadOnlyEntryVm = {
      id: "e-report",
      name: "report.pdf",
      path: "report.pdf",
      revision: "1",
      kind: "file",
      size: null,
      mediaType: "application/pdf",
      mtimeMs: null,
      local: VIRTUAL_LOCAL,
      node: null,
      tags: [],
    };
    filesReadonlyList.mockImplementation(async (domain, drive, path, page) => {
      if (page?.after === "cursor-1") {
        return {
          ...makeListing(domain, drive, path),
          entries: [notes, pageTwoEntry],
          total: 1200,
        };
      }
      return {
        ...makeListing(domain, drive, path),
        next: "cursor-1",
        total: 1200,
      };
    });

    render(
      <ReadOnlyRootBrowser root={root({ asOfMs: AS_OF_MS, state: "current", sentence: null })} />,
    );

    await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-photos`);
    expect(screen.getByTestId(`${READ_ONLY_ROW_TESTID}-e-notes`)).toBeTruthy();
    expect(screen.getByText("Showing 2 of 1200")).toBeTruthy();
    const loadMore = screen.getByRole("button", { name: READ_ONLY_LOAD_MORE_LABEL });
    expect(loadMore).toBeTruthy();
    expect(filesReadonlyList).toHaveBeenCalledWith("tgdrive", "tgdrive", "");

    fireEvent.click(loadMore);

    await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-report`);
    expect(filesReadonlyList).toHaveBeenCalledWith("tgdrive", "tgdrive", "", {
      after: "cursor-1",
    });
    expect(screen.getByTestId(`${READ_ONLY_ROW_TESTID}-e-photos`)).toBeTruthy();
    expect(screen.getAllByTestId(`${READ_ONLY_ROW_TESTID}-e-notes`)).toHaveLength(1);
    expect(screen.queryByRole("button", { name: READ_ONLY_LOAD_MORE_LABEL })).toBeNull();
  });
});

describe("the graph in Files: a row's node, and Open in Files", () => {
  const HELD: GraphDomainsVm = {
    domains: [{ domain: "tgdrive", ready: true, nodes: 3, link: "Connected", sentence: null }],
    sentence: null,
  };
  const MARKED: ReadOnlyEntryVm = {
    ...(TREE[""]?.[1] as ReadOnlyEntryVm),
    node: {
      id: "N1",
      kind: "Resource",
      title: "Notes",
      lifecycle: "active",
      titleGenerated: false,
    },
  };

  beforeEach(() => {
    filesReadonlyList.mockReset();
    filesReadonlyList.mockImplementation(async (domain: string, drive: string, path: string) => {
      const listing = makeListing(domain, drive, path);
      return path === ""
        ? { ...listing, entries: listing.entries.map((e) => (e.id === MARKED.id ? MARKED : e)) }
        : listing;
    });
    filesTargetStore.setState({ target: null });
    graphDomains.mockReset();
    graphDomains.mockRejectedValue({ code: "unsupported", message: "no graph in this build" });
  });

  afterEach(() => {
    cleanup();
  });

  it("puts the node button on an entry with a node where this device holds the graph", async () => {
    graphDomains.mockResolvedValueOnce(HELD);
    render(
      <ReadOnlyRootBrowser root={root({ asOfMs: AS_OF_MS, state: "current", sentence: null })} />,
    );
    expect(await screen.findByRole("button", { name: "Node Notes" })).toBeInTheDocument();
    // A read-only drive's entry without a node is offered none.
    expect(screen.queryByRole("button", { name: "Create node" })).toBeNull();
  });

  it("offers no node button where the graph is not held here", async () => {
    render(
      <ReadOnlyRootBrowser root={root({ asOfMs: AS_OF_MS, state: "current", sentence: null })} />,
    );
    await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-notes`);
    await waitFor(() => expect(graphDomains).toHaveBeenCalled());
    expect(screen.queryByRole("button", { name: /Node/ })).toBeNull();
  });

  it("lists the folder Open in Files names and selects its entry, for its own drive only", async () => {
    render(
      <ReadOnlyRootBrowser root={root({ asOfMs: AS_OF_MS, state: "current", sentence: null })} />,
    );
    await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-notes`);
    act(() => {
      filesTargetStore
        .getState()
        .show({ domain: "neuradrive", drive: "tgdrive", folder: "Photos", entryId: "e-beach" });
    });
    expect(filesReadonlyList).not.toHaveBeenCalledWith("tgdrive", "tgdrive", "Photos");
    act(() => {
      filesTargetStore
        .getState()
        .show({ domain: "tgdrive", drive: "tgdrive", folder: "Photos", entryId: "e-beach" });
    });
    const row = await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-beach`);
    await waitFor(() => expect(row.closest("li")).toHaveAttribute("aria-current", "true"));
    expect(document.activeElement).toBe(row);
    expect(filesReadonlyList).toHaveBeenCalledWith("tgdrive", "tgdrive", "Photos");
    expect(filesTargetStore.getState().target).toBeNull();
  });

  it("opens the file a target asks to be open, and a folder it only selects", async () => {
    render(
      <ReadOnlyRootBrowser root={root({ asOfMs: AS_OF_MS, state: "current", sentence: null })} />,
    );
    await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-notes`);
    const show = (folder: string, entryId: string) =>
      act(() =>
        filesTargetStore
          .getState()
          .show({ domain: "tgdrive", drive: "tgdrive", folder, entryId, open: true }),
      );
    show("", "e-photos");
    await waitFor(() =>
      expect(screen.getByTestId(`${READ_ONLY_ROW_TESTID}-e-photos`).closest("li")).toHaveAttribute(
        "aria-current",
        "true",
      ),
    );
    expect(filesReadonlyGet).not.toHaveBeenCalled();
    show("Photos", "e-beach");
    await waitFor(() => expect(filesReadonlyGet).toHaveBeenCalledWith("tgdrive", "e-beach"));
    expect(filesReadonlyGet).toHaveBeenCalledTimes(1);
  });

  it("lets a target go at once, so a folder that no longer lists never holds the browser", async () => {
    filesReadonlyList.mockImplementation(async (domain: string, drive: string, path: string) => {
      if (path === "Moved")
        throw { code: "not_found", message: "This folder is not in the drive." };
      return makeListing(domain, drive, path);
    });
    render(
      <ReadOnlyRootBrowser root={root({ asOfMs: AS_OF_MS, state: "current", sentence: null })} />,
    );
    const photos = await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-photos`);
    act(() => {
      filesTargetStore
        .getState()
        .show({ domain: "tgdrive", drive: "tgdrive", folder: "Moved", entryId: "e-gone" });
    });
    await waitFor(() =>
      expect(filesReadonlyList).toHaveBeenCalledWith("tgdrive", "tgdrive", "Moved"),
    );
    expect(filesTargetStore.getState().target).toBeNull();
    // The folder the person picks next is listed and stays listed.
    fireEvent.click(photos);
    expect(await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-beach`)).toBeInTheDocument();
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    expect(screen.getByTestId(`${READ_ONLY_ROW_TESTID}-e-beach`)).toBeInTheDocument();
    expect(filesReadonlyList).toHaveBeenLastCalledWith("tgdrive", "tgdrive", "Photos");
  });

  it("auto-advances pages when Open in Files targets an entry past page 1", async () => {
    const pageTwoEntry: ReadOnlyEntryVm = {
      id: "e-sunset",
      name: "sunset.jpg",
      path: "Photos/sunset.jpg",
      revision: "1",
      kind: "image",
      size: null,
      mediaType: "image/jpeg",
      mtimeMs: null,
      local: VIRTUAL_LOCAL,
      node: null,
      tags: [],
    };
    filesReadonlyList.mockImplementation(async (domain, drive, path, page) => {
      if (path === "Photos" && page?.after === "p-cursor-1") {
        return {
          ...makeListing(domain, drive, path),
          entries: [pageTwoEntry],
          total: 2,
        };
      }
      if (path === "Photos") {
        return {
          ...makeListing(domain, drive, path),
          next: "p-cursor-1",
          total: 2,
        };
      }
      return makeListing(domain, drive, path);
    });

    render(
      <ReadOnlyRootBrowser root={root({ asOfMs: AS_OF_MS, state: "current", sentence: null })} />,
    );
    await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-notes`);
    act(() => {
      filesTargetStore
        .getState()
        .show({ domain: "tgdrive", drive: "tgdrive", folder: "Photos", entryId: "e-sunset" });
    });

    const row = await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-sunset`);
    await waitFor(() => expect(row.closest("li")).toHaveAttribute("aria-current", "true"));
    expect(document.activeElement).toBe(row);
    expect(filesReadonlyList).toHaveBeenCalledWith("tgdrive", "tgdrive", "Photos", {
      after: "p-cursor-1",
    });
  });

  it("filesReadonlyListAll walks every page and deduplicates entries", async () => {
    const [, notes] = TREE[""];
    const extra: ReadOnlyEntryVm = {
      id: "e-extra",
      name: "extra.md",
      path: "extra.md",
      revision: "1",
      kind: "file",
      size: null,
      mediaType: "text/markdown",
      mtimeMs: null,
      local: VIRTUAL_LOCAL,
      node: null,
      tags: [],
    };
    filesReadonlyList.mockImplementation(async (domain, drive, path, page) => {
      if (page?.after === "c-1") {
        return { ...makeListing(domain, drive, path), entries: [notes, extra], total: 3 };
      }
      return { ...makeListing(domain, drive, path), next: "c-1", total: 3 };
    });

    const all = await filesReadonlyListAll("tgdrive", "tgdrive", "");
    expect(all.entries.map((entry) => entry.id)).toEqual(["e-photos", "e-notes", "e-extra"]);
    expect(all.next).toBeUndefined();
    expect(filesReadonlyList).toHaveBeenNthCalledWith(1, "tgdrive", "tgdrive", "");
    expect(filesReadonlyList).toHaveBeenNthCalledWith(2, "tgdrive", "tgdrive", "", {
      after: "c-1",
    });
  });

  it("leads back to a file already open on the River stone instead of opening a second viewer", async () => {
    filesReadonlyGet.mockClear();
    const onLeave = vi.fn();
    const handle = { current: null as RoomHandle | null };
    const drive = { server: "https://hq.example.org", domain: "harbor", drive: "harbor" };
    leafDraftsStore.setState({
      openLeaf: {
        node: { id: "node-notes" } as never,
        place: { drive, id: "node-notes" },
        path: [],
        entryId: "e-notes",
      },
    });
    render(
      <RoomOverRiver
        view="files"
        title="Files"
        face={{ left: 200, top: 120, width: 648, height: 500 }}
        makesWay={false}
        handle={handle}
        onLeave={onLeave}
        onSize={() => {}}
        onNeed={() => {}}
      >
        <ReadOnlyRootBrowser
          root={{
            ...root({ asOfMs: AS_OF_MS, state: "current", sentence: null }),
            domain: "harbor",
            drive: "harbor",
            label: "Harbor",
          }}
        />
      </RoomOverRiver>,
    );
    const notesRow = await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-notes`);
    // Entry has node: null (e.g. Linux without graph_node_of_entry), matched synchronously by entryId.
    fireEvent.click(notesRow);
    expect(onLeave).toHaveBeenCalledExactlyOnceWith("elsewhere");
    expect(filesReadonlyGet).not.toHaveBeenCalled();
    expect(screen.queryByTestId("files-read-only-viewer")).toBeNull();
  });

  it("steps back on Escape from versions to the inline viewer and then to the Files room", async () => {
    const onLeave = vi.fn();
    const handle = { current: null as RoomHandle | null };
    filesReadonlyGet.mockResolvedValue(undefined);
    render(
      <RoomOverRiver
        view="files"
        title="Files"
        face={{ left: 200, top: 120, width: 648, height: 500 }}
        makesWay={false}
        handle={handle}
        onLeave={onLeave}
        onSize={() => {}}
        onNeed={() => {}}
      >
        <ReadOnlyRootBrowser
          root={{
            ...root({ asOfMs: AS_OF_MS, state: "current", sentence: null }),
            domain: "harbor",
            drive: "harbor",
            label: "Harbor",
          }}
        />
      </RoomOverRiver>,
    );
    fireEvent.click(await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-notes`));
    expect(await screen.findByTestId("files-read-only-viewer")).toBeInTheDocument();

    const versionsButton = screen.getByRole("button", { name: READ_ONLY_VERSIONS_LABEL });
    fireEvent.click(versionsButton);
    expect(versionsButton).toHaveAttribute("aria-expanded", "true");

    const heading = screen.getByRole("heading", { name: "Files" });
    heading.focus();

    // First Escape closes Versions while keeping the inline viewer open.
    fireEvent.keyDown(heading, { key: "Escape" });
    expect(versionsButton).toHaveAttribute("aria-expanded", "false");
    expect(screen.getByTestId("files-read-only-viewer")).toBeInTheDocument();
    expect(onLeave).not.toHaveBeenCalled();

    // Second Escape closes the inline viewer and returns focus to the file's row.
    fireEvent.keyDown(heading, { key: "Escape" });
    expect(screen.queryByTestId("files-read-only-viewer")).toBeNull();
    expect(await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-notes`)).toHaveFocus();
    expect(onLeave).not.toHaveBeenCalled();

    // Third Escape leaves the Files room.
    fireEvent.keyDown(heading, { key: "Escape" });
    expect(onLeave).toHaveBeenCalledOnce();
  });
});
