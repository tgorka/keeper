import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  CLOSE_LABEL,
  DELETE_LABEL,
  MORE_LABEL,
  NEW_FOLDER_LABEL,
  OPEN_LABEL,
  RENAME_LABEL,
  RENAME_NAME_LABEL,
  SAVE_LABEL,
  UPLOAD_FILES_LABEL,
  UPLOAD_FOLDER_LABEL,
  UPLOAD_LABEL,
} from "@/components/files/drive-writes";
import {
  READ_ONLY_BADGE,
  READ_ONLY_ROW_TESTID,
  ReadOnlyRootBrowser,
} from "@/components/files/read-only-root";
import type { ReadOnlyEntryVm, ReadOnlyListingVm, ReadOnlyRootVm } from "@/lib/ipc/client";
import type { DeletePlanVm } from "@/lib/ipc/gen/DeletePlanVm";
import type { LocalState } from "@/lib/ipc/gen/LocalState";
import type { UploadPlanVm } from "@/lib/ipc/gen/UploadPlanVm";
import type { UploadProgressVm } from "@/lib/ipc/gen/UploadProgressVm";
import type { UploadRunVm } from "@/lib/ipc/gen/UploadRunVm";

const HERE: LocalState = {
  state: { kind: "materialized" },
  pinned: "none",
  releaseAtMs: null,
  arriving: false,
};
const EDIT_ID = "files-6e65757261";
const NO_FOLDER = "Choose a folder for this drive to edit its files.";

const ROOT: ReadOnlyRootVm = {
  domain: "neuradrive",
  drive: "Projects",
  label: "Projects",
  rootId: "op-root",
  write: { writable: true, reason: null },
  freshness: { asOfMs: null, state: "current", sentence: null },
};

function entry(name: string, kind: ReadOnlyEntryVm["kind"], path = name): ReadOnlyEntryVm {
  return {
    id: `e-${path}`,
    name,
    path,
    kind,
    size: kind === "folder" ? null : 12,
    mediaType: name.endsWith(".md") ? "text/markdown" : null,
    mtimeMs: null,
    local: HERE,
    node: null,
    tags: [],
  };
}

function listing(path: string, overrides: Partial<ReadOnlyListingVm> = {}): ReadOnlyListingVm {
  return {
    domain: ROOT.domain,
    drive: ROOT.drive,
    label: ROOT.drive,
    path,
    entries: path === "" ? [entry("Designs", "folder"), entry("notes.md", "file")] : [],
    write: { writable: true, reason: null },
    folderLocal: HERE,
    collection: null,
    card: {
      domain: ROOT.domain,
      drive: ROOT.drive,
      folder: "/Users/tgorka/Projects",
      mode: null,
      modeSentence: null,
      materialized: 1,
      materializedBytes: 12,
      pinned: 0,
      warning: null,
      error: null,
      writeBack: null,
    },
    editId: EDIT_ID,
    queued: null,
    pickUpload: true,
    ...overrides,
  };
}

const PLAN: UploadPlanVm = {
  domain: ROOT.domain,
  drive: ROOT.drive,
  folder: "",
  items: [
    { target: "report.pdf", size: 3_400_000, collides: false, refusal: null },
    { target: "notes.md", size: 2_400, collides: true, refusal: null },
    {
      target: "alias to Photos",
      size: 0,
      collides: false,
      refusal: "It is a link; pick the file it points to instead.",
    },
  ],
  files: 2,
  bytes: 3_402_400,
  collisions: 1,
  refused: 1,
  refusal: null,
  summary: "2 files, 3.4 MB, into “Projects”.",
  question: "A file of this name is already here. What should keeper do with it?",
  choices: [
    { choice: "replace", label: "Replace", sentence: "Your file becomes the new version." },
    { choice: "keep_both", label: "Keep both", sentence: "Added beside it under a free name." },
    { choice: "skip", label: "Skip", sentence: "Those files are not sent." },
  ],
};

const RUN: UploadRunVm = {
  outcomes: [
    {
      target: "report.pdf",
      kind: "waiting",
      sentence: "Waiting for the network: it is sent with the next sync.",
    },
    { target: "notes.md", kind: "sent", sentence: "Sent as “notes (2).md”." },
    {
      target: "alias to Photos",
      kind: "refused",
      sentence: "It is a link; pick the file it points to instead.",
    },
  ],
  sent: 1,
  waiting: 1,
  unconfirmed: 0,
  refused: 1,
  skipped: 0,
  cancelled: false,
  summary: "1 file sent, 1 waiting for the network, 1 not sent.",
};

const PICKS = ["/Users/tgorka/Desktop/report.pdf", "/Users/tgorka/Desktop/notes.md"];

const mock = vi.hoisted(() => ({
  list: vi.fn(),
  plan: vi.fn(),
  run: vi.fn(),
  rename: vi.fn(),
  deletePlan: vi.fn(),
  remove: vi.fn(),
  openHere: vi.fn(),
  readText: vi.fn(),
  dialog: vi.fn(),
  drop: { handler: null as ((event: unknown) => void) | null },
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({ open: (options: unknown) => mock.dialog(options) }));
vi.mock("@tauri-apps/api/webview", () => ({
  getCurrentWebview: () => ({
    onDragDropEvent: (handler: (event: unknown) => void) => {
      mock.drop.handler = handler;
      return Promise.resolve(() => {
        mock.drop.handler = null;
      });
    },
  }),
}));
vi.mock("@/lib/ipc/client", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/ipc/client")>();
  return {
    ...actual,
    filesReadonlyList: (d: string, r: string, p: string) => mock.list(d, r, p),
    filesReadonlyGet: async () => {},
    // A writable drive's roles (119.4) are read at its top; none here.
    filesRoles: async () => ({}),
    // No graph in these tests: the rows carry no node button.
    graphDomains: async () => {
      throw { code: "unsupported", message: "no graph in this build" };
    },
    filesUploadPlan: (d: string, r: string, f: string, s: string[]) => mock.plan(d, r, f, s),
    filesUploadRun: (
      d: string,
      r: string,
      f: string,
      s: string[],
      c: string,
      id: string,
      onProgress: (p: UploadProgressVm) => void,
    ) => mock.run(d, r, f, s, c, id, onProgress),
    filesRename: (d: string, r: string, p: string, n: string) => mock.rename(d, r, p, n),
    filesDeletePlan: (d: string, r: string, p: string) => mock.deletePlan(d, r, p),
    filesDelete: (d: string, r: string, p: string) => mock.remove(d, r, p),
    filesOpenHere: (d: string, r: string, p: string) => mock.openHere(d, r, p),
    syncReadText: (id: string, subpath: string) => mock.readText(id, subpath),
  };
});

beforeEach(() => {
  for (const fn of [mock.list, mock.plan, mock.run, mock.rename, mock.deletePlan, mock.remove]) {
    fn.mockReset();
  }
  mock.list.mockImplementation(async (_d: string, _r: string, path: string) => listing(path));
  mock.openHere.mockReset();
  mock.readText.mockReset();
  mock.readText.mockResolvedValue({
    text: "# notes\n",
    sizeBytes: 8,
    sizeLabel: "8 B",
    oversize: false,
    detail: null,
  });
  mock.dialog.mockReset();
  mock.drop.handler = null;
});

afterEach(() => {
  cleanup();
});

async function rowOf(name: string): Promise<HTMLElement> {
  const row = await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-${name}`);
  return row.closest("li") as HTMLElement;
}

describe("an open drive in Files", () => {
  it("has no Read-only badge, offers its writes, and hands its viewer the drive's edit id", async () => {
    render(<ReadOnlyRootBrowser root={ROOT} />);
    await rowOf("notes.md");
    expect(screen.queryByText(READ_ONLY_BADGE)).toBeNull();
    expect(screen.getByRole("button", { name: UPLOAD_FILES_LABEL })).toBeTruthy();

    fireEvent.click(screen.getByTestId(`${READ_ONLY_ROW_TESTID}-e-notes.md`));
    await screen.findByTestId("files-read-only-viewer");
    await waitFor(() => expect(mock.readText).toHaveBeenCalledWith(EDIT_ID, "notes.md"));
  });

  it("keeps a writable drive without a folder here a preview: no edit id reaches the viewer", async () => {
    mock.list.mockImplementation(async (_d: string, _r: string, path: string) =>
      listing(path, { editId: null }),
    );
    render(<ReadOnlyRootBrowser root={ROOT} />);
    fireEvent.click(await screen.findByTestId(`${READ_ONLY_ROW_TESTID}-e-notes.md`));
    await screen.findByTestId("files-read-only-viewer");
    expect(mock.readText).not.toHaveBeenCalled();
  });

  it("plans an upload, asks the collision question once, runs the answer and says what became of each file", async () => {
    mock.dialog.mockResolvedValue(PICKS);
    mock.plan.mockResolvedValue(PLAN);
    mock.run.mockImplementation(
      async (
        ...args: [string, string, string, string[], string, string, (p: UploadProgressVm) => void]
      ) => {
        args[6]({
          index: 1,
          files: 2,
          current: "report.pdf",
          fileDone: 0,
          fileTotal: 3_400_000,
          done: 0,
          total: 3_402_400,
          sentence: "Sending 1 of 2: report.pdf",
        });
        return RUN;
      },
    );
    render(<ReadOnlyRootBrowser root={ROOT} />);
    await rowOf("notes.md");
    fireEvent.click(screen.getByRole("button", { name: UPLOAD_FILES_LABEL }));

    const panel = await screen.findByRole("region", { name: UPLOAD_LABEL });
    await within(panel).findByText(PLAN.summary);
    expect(mock.dialog).toHaveBeenCalledWith({ multiple: true, directory: false });
    expect(mock.plan).toHaveBeenCalledWith("neuradrive", "Projects", "", PICKS);
    expect(within(panel).getByText(/It is a link/)).toBeTruthy();
    // One question for the batch, its three answers, and no plain Upload beside them.
    expect(within(panel).getByText(PLAN.question as string)).toBeTruthy();
    expect(within(panel).queryByRole("button", { name: UPLOAD_LABEL })).toBeNull();

    const listsBefore = mock.list.mock.calls.length;
    await act(async () => {
      fireEvent.click(within(panel).getByRole("button", { name: "Keep both" }));
    });
    expect(mock.run.mock.calls[0]?.slice(0, 5)).toEqual([
      "neuradrive",
      "Projects",
      "",
      PICKS,
      "keep_both",
    ]);
    await within(panel).findByText(RUN.summary);
    expect(within(panel).getByText(/report.pdf: Waiting for the network/)).toBeTruthy();
    expect(within(panel).queryByText(/Sent as/)).toBeNull();

    fireEvent.click(within(panel).getByRole("button", { name: CLOSE_LABEL }));
    await waitFor(() => expect(mock.list.mock.calls.length).toBeGreaterThan(listsBefore));
    expect(screen.queryByRole("region", { name: UPLOAD_LABEL })).toBeNull();
  });

  it("shows a refused upload's reason and sends nothing", async () => {
    mock.dialog.mockResolvedValue(PICKS);
    mock.plan.mockResolvedValue({
      ...PLAN,
      items: [],
      files: 0,
      collisions: 0,
      question: null,
      choices: [],
      refusal: "This drive is a read-only copy of its git repository.",
      summary: "Nothing can be uploaded into “Projects”.",
    });
    render(<ReadOnlyRootBrowser root={ROOT} />);
    await rowOf("notes.md");
    fireEvent.click(screen.getByRole("button", { name: UPLOAD_FILES_LABEL }));
    const panel = await screen.findByRole("region", { name: UPLOAD_LABEL });
    expect(await within(panel).findByRole("alert")).toHaveTextContent(/read-only copy/);
    expect(within(panel).queryByRole("button", { name: UPLOAD_LABEL })).toBeNull();
    expect(mock.run).not.toHaveBeenCalled();
  });

  it("uploads what is dropped over this drive, and ignores a drop elsewhere", async () => {
    mock.plan.mockResolvedValue({ ...PLAN, question: null, choices: [], collisions: 0 });
    render(
      <>
        <p data-testid="elsewhere">another pane</p>
        <ReadOnlyRootBrowser root={ROOT} />
      </>,
    );
    const notes = await rowOf("notes.md");
    await waitFor(() => expect(mock.drop.handler).not.toBeNull());
    const drop = (target: Element) => {
      document.elementFromPoint = () => target;
      act(() => {
        mock.drop.handler?.({
          payload: { type: "drop", paths: PICKS, position: { x: 10, y: 10 } },
        });
      });
    };

    drop(screen.getByTestId("elsewhere"));
    expect(screen.queryByRole("region", { name: UPLOAD_LABEL })).toBeNull();

    drop(notes);
    await screen.findByRole("region", { name: UPLOAD_LABEL });
    expect(mock.plan).toHaveBeenCalledWith("neuradrive", "Projects", "", PICKS);
  });

  it("keeps a drop made while an upload is open, and plans it when that upload closes", async () => {
    const later = ["/Users/tgorka/Desktop/later.txt"];
    mock.plan.mockImplementation(async (_d: string, _r: string, _f: string, sources: string[]) => ({
      ...PLAN,
      question: null,
      choices: [],
      collisions: 0,
      summary: sources === later ? "1 file, 12 bytes, into “Projects”." : PLAN.summary,
    }));
    render(<ReadOnlyRootBrowser root={ROOT} />);
    const notes = await rowOf("notes.md");
    await waitFor(() => expect(mock.drop.handler).not.toBeNull());
    document.elementFromPoint = () => notes;
    const drop = (paths: string[]) =>
      act(() => {
        mock.drop.handler?.({ payload: { type: "drop", paths, position: { x: 10, y: 10 } } });
      });

    drop(PICKS);
    const panel = await screen.findByRole("region", { name: UPLOAD_LABEL });
    await within(panel).findByText(PLAN.summary);
    drop(later);
    // The open upload stays as it was; the later drop waits its turn.
    expect(within(panel).getByText(PLAN.summary)).toBeTruthy();
    expect(mock.plan).not.toHaveBeenCalledWith("neuradrive", "Projects", "", later);

    fireEvent.click(within(panel).getByRole("button", { name: "Cancel" }));
    const next = await screen.findByRole("region", { name: UPLOAD_LABEL });
    await within(next).findByText("1 file, 12 bytes, into “Projects”.");
    expect(mock.plan).toHaveBeenLastCalledWith("neuradrive", "Projects", "", later);
  });

  it("offers no upload from the chooser where Rust says it cannot feed one", async () => {
    mock.list.mockImplementation(async (_d: string, _r: string, path: string) =>
      listing(path, { pickUpload: false }),
    );
    render(<ReadOnlyRootBrowser root={ROOT} />);
    await rowOf("notes.md");
    expect(screen.queryByRole("button", { name: UPLOAD_FILES_LABEL })).toBeNull();
    expect(screen.queryByRole("button", { name: UPLOAD_FOLDER_LABEL })).toBeNull();
    expect(screen.getByRole("button", { name: NEW_FOLDER_LABEL })).toBeTruthy();
  });

  it("sends skip when nothing is taken, so a name taken meanwhile is never replaced unasked", async () => {
    mock.dialog.mockResolvedValue(PICKS);
    mock.plan.mockResolvedValue({ ...PLAN, question: null, choices: [], collisions: 0 });
    mock.run.mockResolvedValue(RUN);
    render(<ReadOnlyRootBrowser root={ROOT} />);
    await rowOf("notes.md");
    fireEvent.click(screen.getByRole("button", { name: UPLOAD_FILES_LABEL }));
    const panel = await screen.findByRole("region", { name: UPLOAD_LABEL });
    await act(async () => {
      fireEvent.click(await within(panel).findByRole("button", { name: UPLOAD_LABEL }));
    });
    expect(mock.run.mock.calls[0]?.[4]).toBe("skip");
  });

  it("lists two refused picks of one name as two lines", async () => {
    const errors = vi.spyOn(console, "error").mockImplementation(() => {});
    const same = "Another file in this upload has the same name here.";
    mock.dialog.mockResolvedValue(PICKS);
    mock.plan.mockResolvedValue({
      ...PLAN,
      items: [
        { target: "a.txt", size: 0, collides: false, refusal: "It is a link." },
        { target: "a.txt", size: 0, collides: false, refusal: same },
      ],
      files: 0,
      collisions: 0,
      refused: 2,
      question: null,
      choices: [],
    });
    render(<ReadOnlyRootBrowser root={ROOT} />);
    await rowOf("notes.md");
    fireEvent.click(screen.getByRole("button", { name: UPLOAD_FILES_LABEL }));
    const lines = await screen.findByRole("list", { name: "Not uploaded" });
    expect(
      within(lines)
        .getAllByRole("listitem")
        .map((li) => li.textContent),
    ).toEqual(["a.txt: It is a link.", `a.txt: ${same}`]);
    const keyWarnings = errors.mock.calls.filter((call) =>
      call.some((part) => String(part).includes("same key")),
    );
    errors.mockRestore();
    expect(keyWarnings).toEqual([]);
  });

  it("renames an entry in its folder by the name typed", async () => {
    mock.rename.mockResolvedValue("minutes.md");
    render(<ReadOnlyRootBrowser root={ROOT} />);
    const row = await rowOf("notes.md");
    fireEvent.click(within(row).getByRole("button", { name: MORE_LABEL("notes.md") }));
    fireEvent.click(within(row).getByRole("button", { name: RENAME_LABEL }));
    fireEvent.change(within(row).getByRole("textbox", { name: RENAME_NAME_LABEL }), {
      target: { value: "minutes.md" },
    });
    await act(async () => {
      fireEvent.click(within(row).getByRole("button", { name: SAVE_LABEL }));
    });
    expect(mock.rename).toHaveBeenCalledWith("neuradrive", "Projects", "notes.md", "minutes.md");
  });

  it("confirms a delete in Rust's words before it is sent, and refuses where Rust refuses", async () => {
    const plan: DeletePlanVm = {
      question: "Delete the folder “Designs” and everything in it?",
      detail:
        "It and the 1 item in it are deleted from the drive “Projects” on every device that holds it. The drive's history keeps the delete, so it can be reversed; this window has no undo for it.",
      confirm: "Delete",
      refusal: null,
    };
    mock.deletePlan.mockResolvedValueOnce(plan);
    render(<ReadOnlyRootBrowser root={ROOT} />);
    const row = await rowOf("Designs");
    fireEvent.click(within(row).getByRole("button", { name: MORE_LABEL("Designs") }));
    fireEvent.click(within(row).getByRole("button", { name: DELETE_LABEL }));
    const confirm = await within(row).findByRole("group", { name: plan.question });
    expect(within(confirm).getByText(plan.detail)).toBeTruthy();
    expect(mock.remove).not.toHaveBeenCalled();
    await act(async () => {
      fireEvent.click(within(confirm).getByRole("button", { name: "Delete" }));
    });
    expect(mock.remove).toHaveBeenCalledWith("neuradrive", "Projects", "Designs");

    mock.deletePlan.mockResolvedValueOnce({
      ...plan,
      refusal: "“Designs” holds more than 127 items, and one delete takes at most 128.",
    });
    const again = await rowOf("Designs");
    fireEvent.click(within(again).getByRole("button", { name: MORE_LABEL("Designs") }));
    fireEvent.click(within(again).getByRole("button", { name: DELETE_LABEL }));
    expect(await within(again).findByRole("alert")).toHaveTextContent(/more than 127 items/);
    expect(within(again).queryByRole("button", { name: "Delete" })).toBeNull();
  });

  it("says Rust's sentence when a file cannot open here without a folder", async () => {
    mock.openHere.mockRejectedValue({
      code: "internal",
      message: NO_FOLDER,
      accountId: null,
      retriable: false,
    });
    render(<ReadOnlyRootBrowser root={ROOT} />);
    const row = await rowOf("notes.md");
    fireEvent.click(within(row).getByRole("button", { name: MORE_LABEL("notes.md") }));
    await act(async () => {
      fireEvent.click(within(row).getByRole("button", { name: OPEN_LABEL }));
    });
    expect(await screen.findByRole("alert")).toHaveTextContent(NO_FOLDER);
  });
});
