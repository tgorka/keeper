import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ReadOnlyListingVm, ReadOnlyRootVm } from "@/lib/ipc/client";
import type { DriveCardVm } from "@/lib/ipc/gen/DriveCardVm";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { filesTargetStore, showEntryInFiles } from "@/lib/stores/files-target";

const filesReadonlyRoots = vi.fn(async (): Promise<ReadOnlyRootVm[]> => []);
const filesReadonlyList = vi.fn(
  async (_domain: string, _drive: string, _path: string): Promise<ReadOnlyListingVm> => {
    throw new Error("unseeded");
  },
);
const filesReadonlyGet = vi.fn(async (_domain: string, _entryId: string): Promise<void> => {});
const filesPhoneRound = vi.fn(async (): Promise<string[]> => []);
const heard = new Map<string, () => void>();
const filesRoles = vi.fn(
  async (_domain: string, _drive: string): Promise<Record<string, string>> => ({}),
);
const syncBrowse = vi.fn();

vi.mock("@tauri-apps/api/event", () => ({
  listen: async (event: string, told: () => void) => {
    heard.set(event, told);
    return () => heard.delete(event);
  },
}));
vi.mock("@/lib/ipc/client", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/ipc/client")>();
  return {
    ...actual,
    // No graph on the phone tests' drives: the rows carry no node button.
    graphDomains: async () => {
      throw { code: "unsupported", message: "no graph in this build" };
    },
    syncBrowse: (...args: unknown[]) => syncBrowse(...args),
    filesReadonlyRoots: () => filesReadonlyRoots(),
    filesReadonlyList: (domain: string, drive: string, path: string) =>
      filesReadonlyList(domain, drive, path),
    filesReadonlyGet: (domain: string, entryId: string) => filesReadonlyGet(domain, entryId),
    filesPhoneRound: () => filesPhoneRound(),
    filesRoles: (domain: string, drive: string) => filesRoles(domain, drive),
  };
});

import {
  FILES_PHONE_READ_ONLY_ROW_TESTID,
  FilesPhonePane,
} from "@/components/files/files-phone-pane";
import { CHOOSE_FOLDER_LABEL } from "@/components/files/read-only-root";
import {
  FILES_NO_PROFILES_SENTENCE,
  FILES_PANE_TITLE,
  FILES_REFRESH_LABEL,
} from "@/components/layout/files-pane";

const PHONE = { ...DEFAULT_CAPABILITIES, shareOut: true };

beforeEach(() => {
  capabilitiesStore.getState().applySnapshot(DEFAULT_CAPABILITIES);
  syncBrowse.mockReset();
  filesReadonlyRoots.mockReset();
  filesReadonlyRoots.mockResolvedValue([]);
  filesReadonlyList.mockReset();
  filesReadonlyGet.mockReset();
  filesReadonlyGet.mockResolvedValue(undefined);
  filesPhoneRound.mockReset();
  filesPhoneRound.mockResolvedValue([]);
  filesRoles.mockReset();
  filesRoles.mockResolvedValue({});
});

afterEach(() => {
  vi.clearAllMocks();
});

describe("Files on the phone — a fenced drive's read-only root (118.4, AC6)", () => {
  const REASON =
    "This drive is a read-only copy of its git repository. Change it in the git-synced folder; the copy follows on its next update.";
  const WRITE = { writable: false, reason: REASON };
  const ROOT: ReadOnlyRootVm = {
    domain: "fixture",
    drive: "docs",
    label: "docs · read-only copy",
    rootId: "r-root",
    write: WRITE,
    freshness: { asOfMs: 1_764_000_000_000, state: "current", sentence: null },
  };
  const TREE: Record<string, ReadOnlyListingVm["entries"]> = {
    "": [
      {
        id: "e-dir",
        name: "Photos",
        path: "Photos",
        revision: "1",
        kind: "folder",
        size: null,
        mediaType: null,
        mtimeMs: null,
        local: {
          state: { kind: "virtual" as const },
          pinned: "none" as const,
          releaseAtMs: null,
          arriving: false,
        },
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
        size: 2048,
        mediaType: "image/jpeg",
        mtimeMs: 1_764_000_000_000,
        local: {
          state: { kind: "virtual" as const },
          pinned: "none" as const,
          releaseAtMs: null,
          arriving: false,
        },
        node: null,
        tags: [],
      },
    ],
  };

  function seedRoot() {
    filesReadonlyRoots.mockResolvedValue([ROOT]);
    filesReadonlyList.mockImplementation(async (domain, drive, path) => ({
      domain,
      drive,
      label: ROOT.label,
      path,
      entries: TREE[path] ?? [],
      write: WRITE,
      folderLocal: TREE[""][0].local,
      collection: null,
      editId: null,
      queued: null,
      pickUpload: false,
      dropUpload: false,
      empty: null,
      deleteDrive: false,
      card: {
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
      },
    }));
  }

  it("lists the root beside the folders, lists a folder and opens one file, with no write control", async () => {
    capabilitiesStore.getState().applySnapshot(PHONE);
    seedRoot();
    render(<FilesPhonePane />);
    fireEvent.click(await screen.findByTestId(`${FILES_PHONE_READ_ONLY_ROW_TESTID}-fixture-docs`));
    expect(await screen.findByRole("heading", { name: ROOT.label })).toBeInTheDocument();
    expect(screen.getByText(REASON)).toBeInTheDocument();
    expect(screen.getAllByText(ROOT.label)).toHaveLength(1);
    // The drive's state is one line that opens, and leaves an open file the room.
    const state = () => screen.queryByText("0 files on this device · 0 pinned");
    expect(state()).toBeVisible();
    expect(screen.getByText("No folder on this device")).not.toBeVisible();
    fireEvent.click(await screen.findByTestId("files-read-only-row-e-dir"));
    expect(filesReadonlyList).toHaveBeenLastCalledWith("fixture", "docs", "Photos");
    fireEvent.click(await screen.findByTestId("files-read-only-row-e-beach"));
    expect(filesReadonlyGet).toHaveBeenCalledWith("fixture", "e-beach");
    const viewer = await screen.findByTestId("files-read-only-viewer");
    expect(state()).toBeNull();
    expect(within(viewer).getByRole("img")).toHaveAttribute(
      "src",
      "keeper-hq-file://file/fixture/e-beach",
    );
    expect(
      screen.queryByRole("button", { name: /rename|move|delete|upload|save|new|create|edit/i }),
    ).toBeNull();
    expect(syncBrowse).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: `Back to ${FILES_PANE_TITLE}` }));
    expect(
      await screen.findByTestId(`${FILES_PHONE_READ_ONLY_ROW_TESTID}-fixture-docs`),
    ).toBeInTheDocument();
  });

  it("opens the drive a waiting target names, at its folder with the entry focused", async () => {
    capabilitiesStore.getState().applySnapshot(PHONE);
    seedRoot();
    showEntryInFiles({ domain: "fixture", drive: "docs", folder: "Photos", entryId: "e-beach" });
    render(<FilesPhonePane />);
    expect(await screen.findByRole("heading", { name: ROOT.label })).toBeInTheDocument();
    await waitFor(() => expect(screen.getByTestId("files-read-only-row-e-beach")).toHaveFocus());
    expect(filesTargetStore.getState().target).toBeNull();
    // Taken once: Back shows the drives, and stays there.
    fireEvent.click(screen.getByRole("button", { name: `Back to ${FILES_PANE_TITLE}` }));
    expect(
      await screen.findByTestId(`${FILES_PHONE_READ_ONLY_ROW_TESTID}-fixture-docs`),
    ).toBeInTheDocument();
  });

  it("shows no read-only row when this device holds no fenced domain", async () => {
    capabilitiesStore.getState().applySnapshot(PHONE);
    render(<FilesPhonePane />);
    expect(await screen.findByText(FILES_NO_PROFILES_SENTENCE)).toBeInTheDocument();
    await waitFor(() => expect(filesReadonlyRoots).toHaveBeenCalled());
    expect(screen.queryByTestId(`${FILES_PHONE_READ_ONLY_ROW_TESTID}-fixture-docs`)).toBeNull();
  });
});

describe("Files on the phone — keeper-files drive and foreground round (119.5)", () => {
  const WRITABLE_WRITE = { writable: true, reason: null };
  const WRITABLE_ROOT: ReadOnlyRootVm = {
    domain: "fixture",
    drive: "tgdrive",
    label: "tgdrive",
    rootId: "r-tgdrive",
    write: WRITABLE_WRITE,
    freshness: { asOfMs: 1_764_000_000_000, state: "current", sentence: null },
  };
  const LOCAL_VIRTUAL = {
    state: { kind: "virtual" as const },
    pinned: "none" as const,
    releaseAtMs: null,
    arriving: false,
  };
  const LOCAL_PINNED = {
    state: { kind: "materialized" as const },
    pinned: "rule" as const,
    releaseAtMs: null,
    arriving: false,
  };
  const NOTES_TREE: Record<string, ReadOnlyListingVm["entries"]> = {
    "": [
      {
        id: "e-notes",
        name: "notes",
        path: "notes",
        revision: "1",
        kind: "folder",
        size: null,
        mediaType: null,
        mtimeMs: null,
        local: LOCAL_PINNED,
        node: null,
        tags: [],
      },
    ],
    notes: [
      {
        id: "e-alpha",
        name: "alpha.md",
        path: "notes/alpha.md",
        revision: "1",
        kind: "file",
        size: 120,
        mediaType: "text/markdown",
        mtimeMs: 1_764_000_000_000,
        local: LOCAL_PINNED,
        node: {
          id: "n-alpha",
          kind: "Resource",
          title: "Alpha Note",
          lifecycle: "active",
          titleGenerated: false,
        },
        tags: ["shared", "alpha-only"],
      },
      {
        id: "e-beta",
        name: "beta.md",
        path: "notes/beta.md",
        revision: "1",
        kind: "file",
        size: 140,
        mediaType: "text/markdown",
        mtimeMs: 1_764_000_000_000,
        local: LOCAL_PINNED,
        node: {
          id: "n-beta",
          kind: "Resource",
          title: "Beta Note",
          lifecycle: "active",
          titleGenerated: false,
        },
        tags: ["shared", "beta-only"],
      },
      {
        id: "e-gamma",
        name: "gamma.md",
        path: "notes/gamma.md",
        revision: "1",
        kind: "file",
        size: 80,
        mediaType: "text/markdown",
        mtimeMs: 1_764_000_000_000,
        local: LOCAL_VIRTUAL,
        node: null,
        tags: [],
      },
    ],
  };

  function seedWritableDrive() {
    filesReadonlyRoots.mockResolvedValue([WRITABLE_ROOT]);
    filesReadonlyList.mockImplementation(async (domain, drive, path) => ({
      domain,
      drive,
      label: WRITABLE_ROOT.label,
      path,
      entries: NOTES_TREE[path] ?? [],
      write: WRITABLE_WRITE,
      folderLocal: LOCAL_PINNED,
      collection: null,
      editId: null,
      queued: null,
      pickUpload: true,
      dropUpload: false,
      empty: null,
      deleteDrive: false,
      card: {
        domain,
        drive,
        folder: null,
        mode: null,
        modeSentence: null,
        materialized: 2,
        materializedBytes: 260,
        pinned: 2,
        warning: null,
        error: null,
        writeBack: null,
      },
    }));
  }

  it("s1195 AC10: the phone pane lists the three notes with their node marks and tags", async () => {
    capabilitiesStore.getState().applySnapshot(PHONE);
    seedWritableDrive();
    render(<FilesPhonePane />);
    fireEvent.click(
      await screen.findByTestId(`${FILES_PHONE_READ_ONLY_ROW_TESTID}-fixture-tgdrive`),
    );
    fireEvent.click(await screen.findByTestId("files-read-only-row-e-notes"));

    expect(await screen.findByText("alpha.md")).toBeInTheDocument();
    expect(screen.getByText("beta.md")).toBeInTheDocument();
    expect(screen.getByText("gamma.md")).toBeInTheDocument();

    expect(screen.getByText("Linked to Alpha Note")).toBeInTheDocument();
    expect(screen.getByText("Linked to Beta Note")).toBeInTheDocument();
    expect(screen.getAllByText("shared")).toHaveLength(2);
    expect(screen.getByText("alpha-only")).toBeInTheDocument();
    expect(screen.getByText("beta-only")).toBeInTheDocument();
    expect(screen.getAllByTestId("entry-tags")).toHaveLength(2);

    expect(screen.queryByRole("button", { name: CHOOSE_FOLDER_LABEL })).toBeNull();
  });

  it("refresh calls filesPhoneRound and shows a returned sentence", async () => {
    capabilitiesStore.getState().applySnapshot(PHONE);
    seedWritableDrive();
    const sentence = "tgdrive is over its 2 GiB phone budget.";
    filesPhoneRound.mockResolvedValue([sentence]);

    render(<FilesPhonePane />);
    fireEvent.click(
      await screen.findByTestId(`${FILES_PHONE_READ_ONLY_ROW_TESTID}-fixture-tgdrive`),
    );
    await screen.findByTestId("files-read-only-row-e-notes");

    fireEvent.click(screen.getByRole("button", { name: FILES_REFRESH_LABEL }));

    await waitFor(() => expect(filesPhoneRound).toHaveBeenCalledTimes(1));
    expect(await screen.findByRole("alert")).toHaveTextContent(sentence);
    await waitFor(() => expect(filesReadonlyRoots.mock.calls.length).toBeGreaterThanOrEqual(2));
  });

  it("says in the ordinary tone what waits, and no longer than it does", async () => {
    capabilitiesStore.getState().applySnapshot(PHONE);
    seedWritableDrive();
    const why = "Waiting for the network. It stays here and goes up when keeper is back online.";
    const listing = filesReadonlyList.getMockImplementation();
    let waits = true;
    filesReadonlyList.mockImplementation(async (...asked) => {
      const answer = await (listing as NonNullable<typeof listing>)(...asked);
      const problems = waits
        ? [{ path: "notes/a.md", escaped: null, problem: "waitingForNetwork", sentence: why }]
        : [];
      const writeBack = {
        domain: answer.domain,
        drive: answer.drive,
        warning: null,
        error: null,
        problems,
        settling: [],
        uploading: null,
        conflicts: [],
      } as DriveCardVm["writeBack"];
      return { ...answer, card: { ...answer.card, writeBack } };
    });

    render(<FilesPhonePane />);
    fireEvent.click(
      await screen.findByTestId(`${FILES_PHONE_READ_ONLY_ROW_TESTID}-fixture-tgdrive`),
    );
    expect(await screen.findByText(why, { selector: "[role=status]" })).toBeVisible();
    expect(screen.getByText("1 waiting")).toBeVisible();
    expect(screen.queryByRole("alert")).toBeNull();

    // It was sent by a round that nobody pressed for.
    waits = false;
    act(() => heard.get("keeper://files-cards-changed")?.());
    await waitFor(() => expect(screen.queryByText(why)).toBeNull());
    expect(screen.queryByText("1 waiting")).toBeNull();
  });
});
