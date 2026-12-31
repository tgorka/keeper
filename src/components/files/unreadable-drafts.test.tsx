import { open as openFolder } from "@tauri-apps/plugin-dialog";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: vi.fn(),
}));

vi.mock("@/lib/ipc/client", () => ({
  filesUnreadableDrafts: vi.fn(),
  filesUnreadableDraftSave: vi.fn(),
  filesUnreadableDraftDelete: vi.fn(),
}));

import {
  UNREADABLE_DELETE_CONFIRM_LABEL,
  UNREADABLE_DELETE_LABEL,
  UNREADABLE_DRAFTS_HEADING,
  UNREADABLE_KEEP_LABEL,
  UNREADABLE_MAIN_WINDOW_NOTE,
  UNREADABLE_SAVE_LABEL,
  UnreadableDraftBanner,
  UnreadableDraftBannerHost,
  UnreadableDrafts,
} from "@/components/files/unreadable-drafts";
import {
  filesUnreadableDraftDelete,
  filesUnreadableDraftSave,
  filesUnreadableDrafts,
} from "@/lib/ipc/client";
import type { UnreadableDraftVm } from "@/lib/ipc/gen/UnreadableDraftVm";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";

const pickFolder = vi.mocked(openFolder);
const listDrafts = vi.mocked(filesUnreadableDrafts);
const saveDraft = vi.mocked(filesUnreadableDraftSave);
const deleteDraft = vi.mocked(filesUnreadableDraftDelete);

const TRUNCATED_DRAFT: UnreadableDraftVm = {
  id: `${"a".repeat(64)}-01JTESTDRAFT.json`,
  domain: "tgdrive",
  kind: "draft",
  drive: "notes",
  entryId: "entry-diary",
  path: "diary.md",
  byteLen: 142,
  size: "142 B",
  sentence:
    "keeper holds words for this file that it cannot read. You can save them as they are and delete them when you no longer need them.",
};

const ZERO_COPY: UnreadableDraftVm = {
  id: "01JTESTCOPY.copy",
  domain: "tgdrive",
  kind: "copy",
  drive: null,
  entryId: null,
  path: null,
  byteLen: 256,
  size: "256 B",
  sentence:
    "keeper holds a copy set aside in this domain that it cannot read. Its name does not say which file it came from; you can save it as it is and delete it when you no longer need it.",
};

beforeEach(() => {
  vi.clearAllMocks();
  capabilitiesStore.setState({
    capabilities: { ...DEFAULT_CAPABILITIES, revealInFileManager: true },
    hydrated: true,
  });
});

afterEach(() => {
  cleanup();
  capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES, hydrated: false });
});

describe("UnreadableDrafts", () => {
  it("renders nothing when empty", () => {
    const { container } = render(
      <UnreadableDrafts domain="tgdrive" drafts={[]} onChanged={vi.fn()} />,
    );
    expect(container.firstChild).toBeNull();
  });

  it("shows a damaged draft by path and a set-aside .copy by domain only, saves verbatim without deleting, and deletes only after confirmation", async () => {
    const onChanged = vi.fn();
    pickFolder.mockResolvedValue("/Users/ana/Recovered");
    saveDraft.mockResolvedValue({
      path: "/Users/ana/Recovered/diary.md-unreadable-draft-abcd1234.txt",
      fileName: "diary.md-unreadable-draft-abcd1234.txt",
      byteLen: 142,
      sentence:
        "Saved as diary.md-unreadable-draft-abcd1234.txt (142 B). The copy in keeper stays until you delete it.",
    });
    deleteDraft.mockResolvedValue(true);

    render(
      <UnreadableDrafts
        domain="tgdrive"
        drafts={[TRUNCATED_DRAFT, ZERO_COPY]}
        onChanged={onChanged}
      />,
    );

    expect(screen.getByText(UNREADABLE_DRAFTS_HEADING)).toBeInTheDocument();
    expect(screen.getByText("diary.md")).toBeInTheDocument();
    expect(screen.getByText("142 B")).toBeInTheDocument();
    expect(screen.getByText("Copy set aside in tgdrive")).toBeInTheDocument();
    expect(screen.getByText("256 B")).toBeInTheDocument();

    // Save the truncated draft as it is: leaves it untouched and shows confirmation status.
    fireEvent.click(screen.getByRole("button", { name: `${UNREADABLE_SAVE_LABEL}: diary.md` }));
    await waitFor(() =>
      expect(saveDraft).toHaveBeenCalledWith("tgdrive", TRUNCATED_DRAFT.id, "/Users/ana/Recovered"),
    );
    expect(screen.getByRole("status")).toHaveTextContent(
      "Saved as diary.md-unreadable-draft-abcd1234.txt (142 B). The copy in keeper stays until you delete it.",
    );
    expect(deleteDraft).not.toHaveBeenCalled();

    // Clicking Delete asks for explicit confirmation; "Keep it" aborts cleanly.
    fireEvent.click(
      screen.getByRole("button", {
        name: `${UNREADABLE_DELETE_LABEL}: Copy set aside in tgdrive`,
      }),
    );
    expect(deleteDraft).not.toHaveBeenCalled();
    fireEvent.click(
      screen.getByRole("button", {
        name: `${UNREADABLE_KEEP_LABEL}: Copy set aside in tgdrive`,
      }),
    );
    expect(deleteDraft).not.toHaveBeenCalled();

    // Confirming "Delete for good" deletes ONLY that specific copy and calls onChanged.
    fireEvent.click(
      screen.getByRole("button", {
        name: `${UNREADABLE_DELETE_LABEL}: Copy set aside in tgdrive`,
      }),
    );
    fireEvent.click(
      screen.getByRole("button", {
        name: `${UNREADABLE_DELETE_CONFIRM_LABEL}: Copy set aside in tgdrive`,
      }),
    );
    await waitFor(() => expect(deleteDraft).toHaveBeenCalledWith("tgdrive", ZERO_COPY.id));
    expect(onChanged).toHaveBeenCalledTimes(1);
  });

  it("treats cancelling the folder picker as a no-op and surfaces save or delete failures as alerts", async () => {
    pickFolder.mockResolvedValueOnce(null);
    render(<UnreadableDrafts domain="tgdrive" drafts={[TRUNCATED_DRAFT]} onChanged={vi.fn()} />);

    fireEvent.click(screen.getByRole("button", { name: `${UNREADABLE_SAVE_LABEL}: diary.md` }));
    await waitFor(() => expect(pickFolder).toHaveBeenCalledTimes(1));
    expect(saveDraft).not.toHaveBeenCalled();
    expect(screen.queryByRole("alert")).toBeNull();

    pickFolder.mockResolvedValueOnce("/Users/ana/Recovered");
    saveDraft.mockRejectedValueOnce({ code: "internal", message: "Folder is read-only." });
    fireEvent.click(screen.getByRole("button", { name: `${UNREADABLE_SAVE_LABEL}: diary.md` }));
    await waitFor(() =>
      expect(screen.getByRole("alert")).toHaveTextContent("Folder is read-only."),
    );

    deleteDraft.mockRejectedValueOnce({
      code: "internal",
      message: "That file can now be read as a live draft, so keeper did not delete it.",
    });
    fireEvent.click(screen.getByRole("button", { name: `${UNREADABLE_DELETE_LABEL}: diary.md` }));
    fireEvent.click(
      screen.getByRole("button", { name: `${UNREADABLE_DELETE_CONFIRM_LABEL}: diary.md` }),
    );
    await waitFor(() =>
      expect(screen.getByRole("alert")).toHaveTextContent(
        "That file can now be read as a live draft, so keeper did not delete it.",
      ),
    );
  });

  it.each<[string, { revealInFileManager: boolean; shareOut: boolean }]>([
    ["iOS (shareOut enabled)", { revealInFileManager: false, shareOut: true }],
    ["Android (shareOut disabled)", { revealInFileManager: false, shareOut: false }],
  ])("skips the desktop folder picker on %s and saves with destination null", async (_label, caps) => {
    capabilitiesStore.setState({
      capabilities: { ...DEFAULT_CAPABILITIES, ...caps },
      hydrated: true,
    });
    saveDraft.mockResolvedValue({
      path: "/Documents/Unreadable drafts/diary.md-unreadable-draft-abcd1234.txt",
      fileName: "diary.md-unreadable-draft-abcd1234.txt",
      byteLen: 142,
      sentence:
        "Saved as diary.md-unreadable-draft-abcd1234.txt (142 B). The copy in keeper stays until you delete it.",
    });

    render(<UnreadableDrafts domain="tgdrive" drafts={[TRUNCATED_DRAFT]} onChanged={vi.fn()} />);

    fireEvent.click(screen.getByRole("button", { name: `${UNREADABLE_SAVE_LABEL}: diary.md` }));
    await waitFor(() =>
      expect(saveDraft).toHaveBeenCalledWith("tgdrive", TRUNCATED_DRAFT.id, null),
    );
    expect(pickFolder).not.toHaveBeenCalled();
    expect(screen.getByRole("status")).toHaveTextContent(
      "Saved as diary.md-unreadable-draft-abcd1234.txt (142 B). The copy in keeper stays until you delete it.",
    );
  });
});

describe("UnreadableDraftBanner", () => {
  it("loads damaged drafts for the open file, offers save and delete, and clears after deletion", async () => {
    listDrafts.mockResolvedValueOnce([TRUNCATED_DRAFT]).mockResolvedValueOnce([]);
    deleteDraft.mockResolvedValue(true);

    render(<UnreadableDraftBanner domain="tgdrive" entryId="entry-diary" />);

    const banner = await screen.findByRole("region", { name: UNREADABLE_DRAFTS_HEADING });
    expect(listDrafts).toHaveBeenCalledWith("tgdrive", "entry-diary");
    expect(within(banner).getByText("diary.md")).toBeInTheDocument();

    fireEvent.click(
      within(banner).getByRole("button", { name: `${UNREADABLE_DELETE_LABEL}: diary.md` }),
    );
    fireEvent.click(
      within(banner).getByRole("button", {
        name: `${UNREADABLE_DELETE_CONFIRM_LABEL}: diary.md`,
      }),
    );

    await waitFor(() => expect(deleteDraft).toHaveBeenCalledWith("tgdrive", TRUNCATED_DRAFT.id));
    await waitFor(() =>
      expect(screen.queryByRole("region", { name: UNREADABLE_DRAFTS_HEADING })).toBeNull(),
    );
  });

  it("shows read-only main-window guidance in detached windows", async () => {
    listDrafts.mockResolvedValueOnce([TRUNCATED_DRAFT]);

    render(<UnreadableDraftBanner domain="tgdrive" entryId="entry-diary" readOnlyActions />);

    const banner = await screen.findByRole("region", { name: UNREADABLE_DRAFTS_HEADING });
    expect(within(banner).getByText(UNREADABLE_MAIN_WINDOW_NOTE)).toBeInTheDocument();
    expect(within(banner).queryByRole("button", { name: /Save as is/ })).toBeNull();
    expect(within(banner).queryByRole("button", { name: /Delete/ })).toBeNull();
  });

  it("suppresses nested banners inside UnreadableDraftBannerHost so standalone and embedded hosts render only once", async () => {
    listDrafts.mockResolvedValue([TRUNCATED_DRAFT]);

    render(
      <div>
        <UnreadableDraftBanner domain="tgdrive" entryId="entry-diary" readOnlyActions />
        <UnreadableDraftBannerHost>
          <UnreadableDraftBanner domain="tgdrive" entryId="entry-diary" />
        </UnreadableDraftBannerHost>
      </div>,
    );

    const banners = await screen.findAllByRole("region", { name: UNREADABLE_DRAFTS_HEADING });
    expect(banners).toHaveLength(1);
    expect(listDrafts).toHaveBeenCalledTimes(1);
    expect(within(banners[0]).getByText(UNREADABLE_MAIN_WINDOW_NOTE)).toBeInTheDocument();
    expect(within(banners[0]).queryByRole("button", { name: /Save as is/ })).toBeNull();
  });
});
