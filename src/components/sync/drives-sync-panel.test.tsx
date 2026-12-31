import { open as openFolder } from "@tauri-apps/plugin-dialog";
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn(),
}));

vi.mock("@/lib/ipc/client", () => ({
  filesRemoveDeletedHere: vi.fn(),
  filesSyncOverview: vi.fn(),
  filesSyncNow: vi.fn(),
  filesSyncReveal: vi.fn(),
  filesUnreadableDrafts: vi.fn(),
  filesUnreadableDraftSave: vi.fn(),
  filesUnreadableDraftDelete: vi.fn(),
  graphSyncLine: vi.fn(),
}));

import {
  UNREADABLE_DELETE_CONFIRM_LABEL,
  UNREADABLE_DELETE_LABEL,
  UNREADABLE_SAVE_LABEL,
} from "@/components/files/unreadable-drafts";
import {
  DRIVES_SYNC_NOW_LABEL,
  DRIVES_SYNC_POLL_MS,
  DRIVES_SYNC_REMOVE_DELETED_LABEL,
  DRIVES_SYNC_REVEAL_LABEL,
  DrivesSyncPane,
  DrivesSyncSection,
} from "@/components/sync/drives-sync-panel";
import {
  filesRemoveDeletedHere,
  filesSyncNow,
  filesSyncOverview,
  filesSyncReveal,
  filesUnreadableDraftDelete,
  filesUnreadableDraftSave,
  graphSyncLine,
} from "@/lib/ipc/client";
import type { DomainSyncVm } from "@/lib/ipc/gen/DomainSyncVm";
import type { DriveCardVm } from "@/lib/ipc/gen/DriveCardVm";
import type { DrivesSyncVm } from "@/lib/ipc/gen/DrivesSyncVm";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";

const pickFolder = vi.mocked(openFolder);
const overview = vi.mocked(filesSyncOverview);
const removeDeleted = vi.mocked(filesRemoveDeletedHere);
const syncNow = vi.mocked(filesSyncNow);
const reveal = vi.mocked(filesSyncReveal);
const saveDraft = vi.mocked(filesUnreadableDraftSave);
const deleteDraft = vi.mocked(filesUnreadableDraftDelete);
const syncLine = vi.mocked(graphSyncLine);
const LOCKED =
  "This domain's graph is locked on this device: its access was withdrawn or refused, so the edits kept here are not sent and none can be made.";

const EMPTY_QUEUE = { count: 0, bytes: 0, sentence: null, items: [] };

function card(domain: string, drive: string, folder: string | null): DriveCardVm {
  return {
    domain,
    drive,
    folder,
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

const CONNECTED: DomainSyncVm = {
  domain: "tgdrive",
  displayName: "Tgdrive",
  writable: true,
  writesSentence: "Writable: what you change here goes to the server.",
  link: "connected",
  linkSentence: "Connected.",
  outbox: 0,
  queue: EMPTY_QUEUE,
  noDrive: null,
  error: null,
  drives: [
    {
      drive: "tgdrive",
      folderLine: "/Users/ana/Drives/tgdrive",
      hasFolder: true,
      holdingsSentence: "12 files on this device (3.4 MB) · 2 pinned",
      releaseSentence: "Release: automatic",
      arriving: null,
      upload: { path: "big.mov", done: 250, total: 1000, percent: 25, sentence: "Uploading." },
      card: card("tgdrive", "tgdrive", "/Users/ana/Drives/tgdrive"),
    },
  ],
};

const OFFLINE: DomainSyncVm = {
  domain: "neuradrive",
  displayName: "Neuradrive",
  writable: true,
  writesSentence: "Writable: what you change here goes to the server.",
  link: "offline",
  linkSentence: "Can't reach the server; keeper keeps trying. 3 changes wait on this device.",
  outbox: 3,
  queue: {
    count: 1,
    bytes: 2048,
    sentence: "1 file waits to be sent (2 KB).",
    items: [
      {
        requestId: "r1",
        drive: "research",
        name: "scan.pdf",
        size: "2 KB",
        refused: false,
        sentence: "Waiting to be sent.",
      },
    ],
  },
  noDrive: null,
  error: null,
  drives: [
    {
      drive: "research",
      folderLine: "No folder on this device.",
      hasFolder: false,
      holdingsSentence: "0 files on this device (0 B) · 0 pinned",
      releaseSentence: "Release: automatic",
      arriving: "Still arriving from the server.",
      upload: null,
      card: card("neuradrive", "research", null),
    },
  ],
};

const PROBLEMS: DomainSyncVm = {
  ...CONNECTED,
  domain: "household",
  displayName: "Household",
  writable: false,
  writesSentence: "Read-only copy of its git repository: change it in the git-synced folder.",
  drives: [
    {
      ...CONNECTED.drives[0],
      drive: "papers",
      upload: null,
      card: {
        ...card("household", "papers", "/p"),
        writeBack: {
          domain: "household",
          drive: "papers",
          warning: null,
          error: null,
          problems: Array.from({ length: 8 }, (_, i) => ({
            path: `scan-${i}.tiff`,
            escaped: null,
            problem: "failed" as const,
            sentence: "This file could not be sent. keeper tries again.",
          })),
          settling: [],
          uploading: null,
          conflicts: ["plan.sync-conflict-20261201-091500-mac2.md"],
        },
      },
    },
  ],
};

const UNREADABLE: DomainSyncVm = {
  ...CONNECTED,
  domain: "archive",
  displayName: "Archive",
  link: "stopped",
  linkSentence: "This device does not hold a copy of this domain yet.",
  drives: [],
  error: "This device holds no copy of archive.",
};

function view(domains: DomainSyncVm[], empty: string | null = null): DrivesSyncVm {
  return {
    server: "https://hq.example.org",
    serverSentence: "Paired with hq.example.org.",
    domains,
    empty,
  };
}

function setHidden(hidden: boolean) {
  Object.defineProperty(document, "visibilityState", {
    configurable: true,
    get: () => (hidden ? "hidden" : "visible"),
  });
  document.dispatchEvent(new Event("visibilitychange"));
}

beforeEach(() => {
  pickFolder.mockReset();
  overview.mockReset();
  removeDeleted.mockReset();
  syncNow.mockReset();
  reveal.mockReset();
  saveDraft.mockReset();
  deleteDraft.mockReset();
  syncLine.mockReset();
  syncLine.mockResolvedValue({ waiting: 0, caption: null, locked: null });
  capabilitiesStore.setState({
    capabilities: { ...DEFAULT_CAPABILITIES, revealInFileManager: true },
    hydrated: true,
  });
});

afterEach(() => {
  vi.useRealTimers();
  setHidden(false);
});

describe("DrivesSyncSection", () => {
  it("draws each domain's link, queue, upload, problems, conflicts and an unreadable domain", async () => {
    overview.mockResolvedValue(view([CONNECTED, OFFLINE, PROBLEMS, UNREADABLE]));
    render(<DrivesSyncSection />);

    const tg = await screen.findByRole("article", { name: "Tgdrive" });
    expect(within(tg).getByText("Connected.")).toBeInTheDocument();
    const bar = within(tg).getByRole("progressbar", { name: "Upload: tgdrive (Tgdrive)" });
    expect(bar).toHaveAttribute("aria-valuenow", "25");

    const neura = screen.getByRole("article", { name: "Neuradrive" });
    expect(within(neura).getByText(OFFLINE.linkSentence)).toBeInTheDocument();
    expect(within(neura).getByText("1 file waits to be sent (2 KB).")).toBeInTheDocument();
    const queued = within(neura).getByRole("list", { name: "Waiting to be sent: Neuradrive" });
    expect(within(queued).getByText("research: scan.pdf")).toBeInTheDocument();
    expect(within(neura).getByText("Still arriving from the server.")).toBeInTheDocument();
    // No folder here: nothing to reveal.
    expect(within(neura).queryByRole("button", { name: /Reveal in Finder/ })).toBeNull();

    const house = screen.getByRole("article", { name: "Household" });
    const problems = within(house).getByRole("list", {
      name: "Not sent from this folder: papers (Household)",
    });
    // Eight problems fold to five, with a control naming all eight.
    expect(within(problems).getAllByRole("listitem")).toHaveLength(5);
    fireEvent.click(within(house).getByRole("button", { name: /Show all 8/ }));
    expect(within(problems).getAllByRole("listitem")).toHaveLength(8);
    expect(
      within(house).getByText("plan.sync-conflict-20261201-091500-mac2.md"),
    ).toBeInTheDocument();

    const archive = screen.getByRole("article", { name: "Archive" });
    expect(within(archive).getByRole("alert")).toHaveTextContent(
      "This device holds no copy of archive.",
    );
    expect(within(archive).queryByRole("button", { name: /Sync now/ })).toBeNull();
  });

  it("says when the device holds no drive", async () => {
    overview.mockResolvedValue(view([], "This device holds no drive yet."));
    render(<DrivesSyncPane />);
    expect(await screen.findByText("This device holds no drive yet.")).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Sync" })).toBeInTheDocument();
  });

  it("says once that the server does not know this device, and no more that it takes changes", async () => {
    const said = "The server does not recognise this device; keeper keeps asking.";
    const unknown: DomainSyncVm = { ...UNREADABLE, linkSentence: said, error: said };
    overview.mockResolvedValue(view([unknown]));
    render(<DrivesSyncSection />);
    const archive = await screen.findByRole("article", { name: "Archive" });
    expect(within(archive).getAllByText(said)).toHaveLength(1);
    expect(within(archive).queryByRole("alert")).toBeNull();
    expect(within(archive).queryByText(UNREADABLE.writesSentence)).toBeNull();
    expect(within(archive).queryByRole("button")).toBeNull();
  });

  it("says each domain's graph edits waiting to sync and a locked graph queue, in Rust's words", async () => {
    overview.mockResolvedValue(view([CONNECTED, OFFLINE, UNREADABLE]));
    syncLine.mockImplementation(async (domain: string) => {
      if (domain === "tgdrive") {
        return { waiting: 2, caption: "2 graph edits waiting to sync", locked: null };
      }
      if (domain === "neuradrive") {
        return { waiting: 1, caption: "1 graph edit waiting to sync", locked: LOCKED };
      }
      throw { code: "notFound", message: "archive is not held here" };
    });
    render(<DrivesSyncSection />);
    const tg = await screen.findByRole("article", { name: "Tgdrive" });
    expect(await within(tg).findByText("2 graph edits waiting to sync")).toBeInTheDocument();
    expect(within(tg).queryByRole("alert")).toBeNull();
    const neura = screen.getByRole("article", { name: "Neuradrive" });
    expect(await within(neura).findByRole("alert")).toHaveTextContent(LOCKED);
    expect(within(neura).getByText("1 graph edit waiting to sync")).toBeInTheDocument();
    // A domain that cannot be opened is not asked for its graph.
    expect(syncLine).not.toHaveBeenCalledWith("archive");
  });

  it("says nothing of the graph where it is not part of the build", async () => {
    overview.mockResolvedValue(view([CONNECTED]));
    syncLine.mockRejectedValue({
      code: "unsupported",
      message: "the graph is not part of this build",
    });
    render(<DrivesSyncSection />);
    const tg = await screen.findByRole("article", { name: "Tgdrive" });
    await waitFor(() => expect(syncLine).toHaveBeenCalledWith("tgdrive"));
    expect(within(tg).queryByTestId("drives-sync-graph")).toBeNull();
    expect(within(tg).queryByRole("alert")).toBeNull();
  });

  it("runs Sync now on the domain, shows what it did and reads the view again", async () => {
    overview.mockResolvedValue(view([OFFLINE]));
    syncNow.mockResolvedValue({
      domain: "neuradrive",
      sent: 0,
      waiting: 1,
      refused: 0,
      dropped: 0,
      sentence: "1 file still waits for the network.",
    });
    render(<DrivesSyncSection />);
    const button = await screen.findByRole("button", {
      name: `${DRIVES_SYNC_NOW_LABEL}: Neuradrive`,
    });
    const reads = overview.mock.calls.length;
    fireEvent.click(button);
    expect(syncNow).toHaveBeenCalledWith("neuradrive");
    expect(await screen.findByText("1 file still waits for the network.")).toHaveAttribute(
      "role",
      "status",
    );
    await waitFor(() => expect(overview.mock.calls.length).toBeGreaterThan(reads));
  });

  it("says a failed Sync now as an alert", async () => {
    overview.mockResolvedValue(view([CONNECTED]));
    syncNow.mockRejectedValue({ code: "internal", message: "You are no longer a member." });
    render(<DrivesSyncSection />);
    fireEvent.click(await screen.findByRole("button", { name: /Sync now: Tgdrive/ }));
    const article = screen.getByRole("article", { name: "Tgdrive" });
    await waitFor(() =>
      expect(within(article).getByRole("alert")).toHaveTextContent("You are no longer a member."),
    );
  });

  it("reveals a drive's folder by naming the drive, and only where a file manager exists", async () => {
    overview.mockResolvedValue(view([CONNECTED]));
    reveal.mockResolvedValue();
    const { unmount } = render(<DrivesSyncSection />);
    fireEvent.click(
      await screen.findByRole("button", {
        name: `${DRIVES_SYNC_REVEAL_LABEL}: tgdrive (Tgdrive)`,
      }),
    );
    expect(reveal).toHaveBeenCalledWith("tgdrive", "tgdrive");
    unmount();

    capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES, hydrated: true });
    render(<DrivesSyncSection />);
    await screen.findByRole("article", { name: "Tgdrive" });
    expect(screen.queryByRole("button", { name: /Reveal in Finder/ })).toBeNull();
  });

  it("reads again every two seconds while shown, not while hidden, and never after unmount", async () => {
    vi.useFakeTimers();
    overview.mockResolvedValue(view([CONNECTED]));
    const { unmount } = render(<DrivesSyncSection />);
    await act(async () => {});
    expect(overview).toHaveBeenCalledTimes(1);

    await act(async () => {
      await vi.advanceTimersByTimeAsync(DRIVES_SYNC_POLL_MS);
    });
    expect(overview).toHaveBeenCalledTimes(2);

    setHidden(true);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(DRIVES_SYNC_POLL_MS * 3);
    });
    // The read already scheduled when the window hid stops the chain.
    const whileHidden = overview.mock.calls.length;
    expect(whileHidden).toBeLessThanOrEqual(3);
    await act(async () => {
      await vi.advanceTimersByTimeAsync(DRIVES_SYNC_POLL_MS * 3);
    });
    expect(overview).toHaveBeenCalledTimes(whileHidden);

    await act(async () => {
      setHidden(false);
    });
    expect(overview).toHaveBeenCalledTimes(whileHidden + 1);

    unmount();
    await act(async () => {
      await vi.advanceTimersByTimeAsync(DRIVES_SYNC_POLL_MS * 3);
    });
    expect(overview).toHaveBeenCalledTimes(whileHidden + 1);
  });

  it("shows damaged drafts on the drive card, domain-only .copy files on the domain, and left domains with unreadable drafts until explicitly deleted", async () => {
    const truncatedDraft = {
      id: "aaaa-cut.json",
      domain: "tgdrive",
      kind: "draft" as const,
      drive: "tgdrive",
      entryId: "entry-1",
      path: "notes/diary.md",
      byteLen: 140,
      size: "140 B",
      sentence:
        "keeper holds words for this file that it cannot read. You can save them as they are and delete them when you no longer need them.",
    };
    const zeroCopy = {
      id: "01JZERO.copy",
      domain: "tgdrive",
      kind: "copy" as const,
      drive: null,
      entryId: null,
      path: null,
      byteLen: 256,
      size: "256 B",
      sentence:
        "keeper holds a copy set aside in this domain that it cannot read. Its name does not say which file it came from; you can save it as it is and delete it when you no longer need it.",
    };
    const leftCopy = {
      id: "01JLEFT.copy",
      domain: "departed",
      kind: "copy" as const,
      drive: null,
      entryId: null,
      path: null,
      byteLen: 64,
      size: "64 B",
      sentence:
        "keeper holds a copy set aside in this domain that it cannot read. Its name does not say which file it came from; you can save it as it is and delete it when you no longer need it.",
    };
    const withDamaged: DomainSyncVm = {
      ...CONNECTED,
      unreadableDrafts: [zeroCopy],
      drives: [
        {
          ...CONNECTED.drives[0],
          card: {
            ...CONNECTED.drives[0].card,
            unreadableDrafts: [truncatedDraft],
          },
        },
      ],
    };
    const leftDomain: DomainSyncVm = {
      domain: "departed",
      displayName: "Departed",
      writable: false,
      writesSentence: "",
      link: "stopped",
      linkSentence: "You left this domain. keeper still holds words from it that it cannot read.",
      outbox: 0,
      queue: EMPTY_QUEUE,
      drives: [],
      noDrive: null,
      error: null,
      unreadableDrafts: [leftCopy],
      left: true,
    };

    overview.mockResolvedValue(view([withDamaged, leftDomain]));
    pickFolder.mockResolvedValue("/Users/ana/Exports");
    saveDraft.mockResolvedValue({
      path: "/Users/ana/Exports/diary.md-unreadable-draft-12345678.txt",
      fileName: "diary.md-unreadable-draft-12345678.txt",
      byteLen: 140,
      sentence:
        "Saved as diary.md-unreadable-draft-12345678.txt (140 B). The copy in keeper stays until you delete it.",
    });
    deleteDraft.mockResolvedValue(true);

    render(<DrivesSyncSection />);

    const tg = await screen.findByRole("article", { name: "Tgdrive" });
    const driveSection = within(tg).getByRole("region", { name: "tgdrive (Tgdrive)" });
    expect(within(driveSection).getByText("notes/diary.md")).toBeInTheDocument();
    expect(within(tg).getByText("Copy set aside in tgdrive")).toBeInTheDocument();

    // Left domain appears without Sync now and without querying graphSyncLine.
    const leftArticle = screen.getByRole("article", { name: "Departed" });
    expect(
      within(leftArticle).getByText(
        "You left this domain. keeper still holds words from it that it cannot read.",
      ),
    ).toBeInTheDocument();
    expect(within(leftArticle).queryByRole("button", { name: /Sync now/ })).toBeNull();
    expect(syncLine).not.toHaveBeenCalledWith("departed");

    // Save the truncated draft verbatim from the drive card; never deletes it.
    fireEvent.click(
      within(driveSection).getByRole("button", {
        name: `${UNREADABLE_SAVE_LABEL}: notes/diary.md`,
      }),
    );
    await waitFor(() =>
      expect(saveDraft).toHaveBeenCalledWith("tgdrive", truncatedDraft.id, "/Users/ana/Exports"),
    );
    expect(deleteDraft).not.toHaveBeenCalled();

    // Delete the all-zeros .copy after confirmation and refresh overview.
    const readsBeforeDelete = overview.mock.calls.length;
    fireEvent.click(
      within(tg).getByRole("button", {
        name: `${UNREADABLE_DELETE_LABEL}: Copy set aside in tgdrive`,
      }),
    );
    fireEvent.click(
      within(tg).getByRole("button", {
        name: `${UNREADABLE_DELETE_CONFIRM_LABEL}: Copy set aside in tgdrive`,
      }),
    );
    await waitFor(() => expect(deleteDraft).toHaveBeenCalledWith("tgdrive", zeroCopy.id));
    await waitFor(() => expect(overview.mock.calls.length).toBeGreaterThan(readsBeforeDelete));
  });

  it("shows Remove it here on openUnknown problem rows and refreshes after removal", async () => {
    const withOpenUnknown: DomainSyncVm = {
      ...CONNECTED,
      drives: [
        {
          ...CONNECTED.drives[0],
          upload: null,
          card: {
            ...card("tgdrive", "tgdrive", "/Users/ana/Drives/tgdrive"),
            writeBack: {
              domain: "tgdrive",
              drive: "tgdrive",
              warning: null,
              error: null,
              problems: [
                {
                  path: "notes/gone.md",
                  escaped: null,
                  problem: "openUnknown",
                  sentence:
                    "This file was deleted on another device. keeper cannot tell on this system whether another program has it open, so it stays on this disk until you delete it here.",
                },
                {
                  path: "notes/failed.md",
                  escaped: null,
                  problem: "failed",
                  sentence: "This file could not be sent. keeper tries again.",
                },
              ],
              settling: [],
              uploading: null,
              conflicts: [],
            },
          },
        },
      ],
    };
    overview.mockResolvedValue(view([withOpenUnknown]));
    removeDeleted.mockResolvedValue(true);

    render(<DrivesSyncSection />);
    const tg = await screen.findByRole("article", { name: "Tgdrive" });
    const removeButton = within(tg).getByRole("button", {
      name: `${DRIVES_SYNC_REMOVE_DELETED_LABEL}: notes/gone.md`,
    });
    expect(
      within(tg).queryByRole("button", {
        name: `${DRIVES_SYNC_REMOVE_DELETED_LABEL}: notes/failed.md`,
      }),
    ).toBeNull();

    const reads = overview.mock.calls.length;
    fireEvent.click(removeButton);
    await waitFor(() =>
      expect(removeDeleted).toHaveBeenCalledWith("tgdrive", "tgdrive", "notes/gone.md"),
    );
    await waitFor(() => expect(overview.mock.calls.length).toBeGreaterThan(reads));
  });

  it("names an unlistable subfolder and an unmarkable disk on the drive card", async () => {
    const unmarkable =
      "/Volumes/Stick: keeper could not mark this disk (it may be read-only). Files missing from this disk are not deleted from the drive until it can be marked, or until you delete them in keeper. Changed files are still sent.";
    const unlistable =
      "keeper cannot look inside this folder, and a file missing from this disk may have been moved into it. Files missing from this disk are not deleted from the drive until this folder can be read, or until you delete them in keeper.";
    const unlooked: DomainSyncVm = {
      ...CONNECTED,
      drives: [
        {
          ...CONNECTED.drives[0],
          drive: "notes",
          upload: null,
          card: {
            ...card("tgdrive", "notes", "/Volumes/Stick/Drive"),
            writeBack: {
              domain: "tgdrive",
              drive: "notes",
              warning: unmarkable,
              error: null,
              problems: [
                {
                  path: "Docs/Private",
                  escaped: null,
                  problem: "unlistable",
                  sentence: unlistable,
                },
              ],
              settling: [],
              uploading: null,
              conflicts: [],
            },
          },
        },
      ],
    };
    overview.mockResolvedValue(view([unlooked]));
    render(<DrivesSyncSection />);

    const drive = await screen.findByRole("region", { name: "notes (Tgdrive)" });
    expect(within(drive).getByRole("status")).toHaveTextContent(unmarkable);
    const list = within(drive).getByRole("list", {
      name: "Not sent from this folder: notes (Tgdrive)",
    });
    expect(within(list).getByText("Docs/Private")).toBeInTheDocument();
    expect(within(list).getByText(unlistable)).toBeInTheDocument();
  });
});
