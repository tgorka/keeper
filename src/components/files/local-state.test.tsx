import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const filesRemoveDeletedHere = vi.fn();
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  filesRemoveDeletedHere: (...args: unknown[]) => filesRemoveDeletedHere(...args),
}));

import {
  SYNC_CONFLICT_NOTE,
  SYNC_CONFLICT_SENTENCE,
  SYNC_CONFLICT_TITLE,
} from "@/components/sync/conflict-copies";
import type { DriveCardVm } from "@/lib/ipc/gen/DriveCardVm";
import type { LocalState } from "@/lib/ipc/gen/LocalState";
import type { NodeMark } from "@/lib/ipc/gen/NodeMark";
import type { WriteBackProblem } from "@/lib/ipc/gen/WriteBackProblem";
import type { WriteBackVm } from "@/lib/ipc/gen/WriteBackVm";
import {
  DOWNLOAD_LABEL,
  DriveCard,
  EntryTags,
  FileActions,
  LOCAL_VIRTUAL_SENTENCE,
  LOCAL_VIRTUAL_TEXT,
  LocalStateMark,
  localStateText,
  PIN_LABEL,
  PinButton,
  RELEASE_LABEL,
  RELEASE_NOW_LABEL,
  REMOVE_DELETED_HERE_LABEL,
  UNPIN_LABEL,
  WRITE_BACK_PROBLEMS_LABEL,
  WRITE_BACK_SETTLING_LABEL,
} from "./local-state";

beforeEach(() => {
  filesRemoveDeletedHere.mockReset().mockResolvedValue(true);
});

afterEach(() => {
  cleanup();
});

function makeLocalState(overrides: Partial<LocalState> = {}): LocalState {
  return {
    state: { kind: "virtual" },
    pinned: "none",
    releaseAtMs: null,
    arriving: false,
    ...overrides,
  };
}

function makeDriveCard(overrides: Partial<DriveCardVm> = {}): DriveCardVm {
  return {
    domain: "acme",
    drive: "Shared",
    folder: "/Users/alice/keeper/Shared",
    mode: null,
    modeSentence: null,
    materialized: 12,
    materializedBytes: 4096,
    pinned: 3,
    warning: null,
    error: null,
    writeBack: null,
    ...overrides,
  };
}

describe("localStateText", () => {
  it("formats a virtual file", () => {
    expect(localStateText(makeLocalState({ state: { kind: "virtual" } }))).toBe(LOCAL_VIRTUAL_TEXT);
  });

  it("formats a materializing file percentage", () => {
    expect(
      localStateText(
        makeLocalState({
          state: { kind: "materializing", done: 40, total: 100 },
        }),
      ),
    ).toBe("Downloading 40%");
  });

  it("formats materialized state with folder pin and arriving", () => {
    expect(
      localStateText(
        makeLocalState({
          state: { kind: "materialized" },
          pinned: "folder",
          arriving: true,
        }),
      ),
    ).toBe("On this device · In a pinned folder · Still arriving");
  });
});

describe("LocalStateMark", () => {
  it("renders the virtual explanation sentence and title", () => {
    render(<LocalStateMark local={makeLocalState({ state: { kind: "virtual" } })} />);

    expect(screen.getByText(LOCAL_VIRTUAL_SENTENCE)).toBeTruthy();
    expect(screen.getByTestId("local-state").getAttribute("title")).toBe(LOCAL_VIRTUAL_SENTENCE);
  });

  it("renders a progressbar while materializing", () => {
    render(
      <LocalStateMark
        local={makeLocalState({
          state: { kind: "materializing", done: 40, total: 100 },
        })}
      />,
    );

    const progress = screen.getByRole("progressbar", { name: "Download progress" });
    expect(progress.getAttribute("value")).toBe("40");
    expect(progress.getAttribute("max")).toBe("100");
  });
});

describe("EntryTags", () => {
  it("shows tags and linked archived node text", () => {
    const node: NodeMark = {
      id: "node-1",
      kind: "document",
      title: "A",
      lifecycle: "archived",
      titleGenerated: false,
    };

    render(<EntryTags node={node} tags={["finance", "q4"]} />);

    expect(screen.getByText("Linked to A (archived)")).toBeTruthy();
    expect(screen.queryByText(/\(generated title\)/)).toBeNull();
    expect(screen.getByText("finance")).toBeTruthy();
    expect(screen.getByText("q4")).toBeTruthy();
  });

  it("marks a generated node title on active and archived nodes", () => {
    const activeNode: NodeMark = {
      id: "node-2",
      kind: "document",
      title: "Draft",
      lifecycle: "active",
      titleGenerated: true,
    };
    const archivedNode: NodeMark = {
      id: "node-3",
      kind: "document",
      title: "Old",
      lifecycle: "archived",
      titleGenerated: true,
    };

    const { rerender } = render(<EntryTags node={activeNode} tags={[]} />);
    expect(screen.getByText("Linked to Draft (generated title)")).toBeTruthy();

    rerender(<EntryTags node={archivedNode} tags={[]} />);
    expect(screen.getByText("Linked to Old (archived) (generated title)")).toBeTruthy();
  });

  it("renders nothing when there is no node and no tags", () => {
    const { container } = render(<EntryTags node={null} tags={[]} />);
    expect(container.firstChild).toBeNull();
  });
});

describe("PinButton", () => {
  it("calls onPin when unpinned", async () => {
    const onPin = vi.fn();
    const onUnpin = vi.fn();

    render(<PinButton pinned="none" busy={false} onPin={onPin} onUnpin={onUnpin} />);

    fireEvent.click(screen.getByRole("button", { name: PIN_LABEL }));
    expect(onPin).toHaveBeenCalledTimes(1);
    expect(onUnpin).not.toHaveBeenCalled();
  });

  it("calls onUnpin when pinned on the entry", async () => {
    const onPin = vi.fn();
    const onUnpin = vi.fn();

    render(<PinButton pinned="entry" busy={false} onPin={onPin} onUnpin={onUnpin} />);

    fireEvent.click(screen.getByRole("button", { name: UNPIN_LABEL }));
    expect(onUnpin).toHaveBeenCalledTimes(1);
    expect(onPin).not.toHaveBeenCalled();
  });

  it("renders no button when pinned by folder", () => {
    render(<PinButton pinned="folder" busy={false} onPin={vi.fn()} onUnpin={vi.fn()} />);

    expect(screen.queryByRole("button")).toBeNull();
  });
});

describe("FileActions", () => {
  it("shows Download for a virtual file", async () => {
    const onDownload = vi.fn();

    render(
      <FileActions
        local={makeLocalState({ state: { kind: "virtual" } })}
        busy={false}
        onDownload={onDownload}
        onRelease={vi.fn()}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: DOWNLOAD_LABEL }));
    expect(onDownload).toHaveBeenCalledTimes(1);
  });

  it("shows Release for an unpinned materialized file", async () => {
    const onRelease = vi.fn();

    render(
      <FileActions
        local={makeLocalState({ state: { kind: "materialized" }, pinned: "none" })}
        busy={false}
        onDownload={vi.fn()}
        onRelease={onRelease}
      />,
    );

    fireEvent.click(screen.getByRole("button", { name: RELEASE_LABEL }));
    expect(onRelease).toHaveBeenCalledTimes(1);
  });

  it("shows nothing for a pinned materialized file", () => {
    render(
      <FileActions
        local={makeLocalState({ state: { kind: "materialized" }, pinned: "entry" })}
        busy={false}
        onDownload={vi.fn()}
        onRelease={vi.fn()}
      />,
    );

    expect(screen.queryByRole("button")).toBeNull();
  });
});

describe("DriveCard", () => {
  it("shows the error as an alert and hides Release now when error is set", () => {
    render(
      <DriveCard
        card={makeDriveCard({ error: "Folder is missing" })}
        busy={false}
        onReleaseNow={vi.fn()}
      />,
    );

    const alert = screen.getByRole("alert");
    expect(alert.textContent).toBe("Folder is missing");
    expect(screen.queryByRole("button", { name: RELEASE_NOW_LABEL })).toBeNull();
  });

  it("calls onReleaseNow when Release now is clicked", async () => {
    const onReleaseNow = vi.fn();

    render(<DriveCard card={makeDriveCard()} busy={false} onReleaseNow={onReleaseNow} />);

    fireEvent.click(screen.getByRole("button", { name: RELEASE_NOW_LABEL }));
    expect(onReleaseNow).toHaveBeenCalledTimes(1);
  });

  it("renders the scheduled mode line", () => {
    render(
      <DriveCard
        card={makeDriveCard({ mode: { mode: "scheduled", slot: "03:00" } })}
        busy={false}
        onReleaseNow={vi.fn()}
      />,
    );

    expect(screen.getByText("Release: daily at 03:00")).toBeTruthy();
  });

  it("names what write-back could not send, each with its sentence, and settling paths apart", () => {
    render(
      <DriveCard
        card={makeDriveCard({
          writeBack: {
            domain: "acme",
            drive: "Shared",
            warning: null,
            error: null,
            problems: [
              {
                path: "bad\uFFFD.txt",
                escaped: "bad\\xff.txt",
                problem: "unspellable",
                sentence: "This name is not text.",
              },
              {
                path: "Notes.txt",
                escaped: null,
                problem: "caseCollision",
                sentence: "You must rename one of them.",
              },
            ],
            settling: ["recording.m4a"],
            uploading: { path: "video.mov", done: 25, total: 100, sentence: "Uploading." },
            conflicts: [],
          },
        })}
        busy={false}
        onReleaseNow={vi.fn()}
      />,
    );

    const problems = screen.getByRole("list", { name: WRITE_BACK_PROBLEMS_LABEL });
    const items = within(problems).getAllByRole("listitem");
    expect(items.map((item) => item.textContent)).toEqual([
      "bad\\xff.txtThis name is not text.",
      "Notes.txtYou must rename one of them.",
    ]);
    const settling = screen.getByRole("list", { name: WRITE_BACK_SETTLING_LABEL });
    expect(settling.textContent).toBe("recording.m4a");
    expect(screen.getByText("Uploading. video.mov: 25%")).toBeTruthy();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("shows a paused folder's sentence", () => {
    render(
      <DriveCard
        card={makeDriveCard({
          writeBack: {
            domain: "acme",
            drive: "Shared",
            warning: "The disk that holds this folder is not here.",
            error: null,
            problems: [],
            settling: [],
            uploading: null,
            conflicts: [],
          },
        })}
        busy={false}
        onReleaseNow={vi.fn()}
      />,
    );

    expect(screen.getByRole("status").textContent).toBe(
      "The disk that holds this folder is not here.",
    );
  });

  it("lists the drive's conflict copies in the Sync pane's words, as a status and never an alert", () => {
    render(
      <DriveCard
        card={makeDriveCard({
          writeBack: {
            domain: "acme",
            drive: "Shared",
            warning: null,
            error: null,
            problems: [],
            settling: [],
            uploading: null,
            conflicts: ["notes/a.sync-conflict-20270115-080000-mac2.md"],
          },
        })}
        busy={false}
        onReleaseNow={vi.fn()}
      />,
    );

    const list = screen.getByRole("list", { name: `${SYNC_CONFLICT_TITLE}: Shared` });
    expect(
      within(list)
        .getAllByRole("listitem")
        .map((item) => item.textContent),
    ).toEqual(["notes/a.sync-conflict-20270115-080000-mac2.md"]);
    expect(screen.getByRole("status").textContent).toBe(SYNC_CONFLICT_SENTENCE);
    expect(screen.getByText(SYNC_CONFLICT_NOTE)).toBeTruthy();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("names an unlistable subfolder and an unmarkable disk on the drive card", () => {
    const unmarkable =
      "/Volumes/Stick: keeper could not mark this disk (it may be read-only). Files missing from this disk are not deleted from the drive until it can be marked, or until you delete them in keeper. Changed files are still sent.";
    const unlistable =
      "keeper cannot look inside this folder, and a file missing from this disk may have been moved into it. Files missing from this disk are not deleted from the drive until this folder can be read, or until you delete them in keeper.";
    render(
      <DriveCard
        card={makeDriveCard({
          writeBack: {
            domain: "acme",
            drive: "Shared",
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
        })}
        busy={false}
        onReleaseNow={vi.fn()}
      />,
    );

    expect(screen.getByRole("status").textContent).toBe(unmarkable);
    const list = screen.getByRole("list", { name: "Not sent from this folder" });
    expect(within(list).getByText("Docs/Private")).toBeTruthy();
    expect(within(list).getByText(unlistable)).toBeTruthy();
  });
});

describe("the drive card on a phone", () => {
  const card: DriveCardVm = {
    domain: "fixture",
    drive: "tgdrive",
    folder: "/files/tgdrive",
    mode: null,
    modeSentence: null,
    materialized: 3,
    materializedBytes: 300,
    pinned: 1,
    warning: null,
    error: null,
    writeBack: null,
  };
  const writeBack: WriteBackVm = {
    domain: "fixture",
    drive: "tgdrive",
    warning: null,
    error: null,
    problems: [],
    settling: ["recording.m4a"],
    uploading: null,
    conflicts: [],
  };
  const show = (more: Partial<DriveCardVm>) =>
    render(<DriveCard folded card={{ ...card, ...more }} busy={false} onReleaseNow={() => {}} />);
  const COUNT = "3 files on this device · 1 pinned";

  it("is one line that opens, and says nothing of what needs nobody", () => {
    show({ writeBack });
    expect(screen.getByText(COUNT)).toBeVisible();
    expect(screen.getByText("/files/tgdrive")).not.toBeVisible();
    expect(screen.queryByText(/attention/)).toBeNull();
    fireEvent.click(screen.getByText(COUNT));
    expect(screen.getByText("/files/tgdrive")).toBeVisible();
    expect(screen.getByRole("button", { name: "Release now" })).toBeVisible();
  });

  it("counts the files that wait for the person, not what keeper goes on with", () => {
    const line = (problem: WriteBackProblem) => ({
      path: `${problem}.md`,
      escaped: null,
      problem,
      sentence: `Sentence of ${problem}.`,
    });
    const { unmount } = show({ writeBack: { ...writeBack, conflicts: ["a.md"] } });
    expect(screen.getByText("1 needs attention")).toBeVisible();
    unmount();
    const offline = [line("waitingForNetwork"), line("changedWhileUploading")];
    const second = show({ writeBack: { ...writeBack, problems: offline } });
    expect(screen.queryByText(/attention/)).toBeNull();
    second.unmount();
    show({
      writeBack: { ...writeBack, conflicts: ["a.md"], problems: [...offline, line("failed")] },
    });
    expect(screen.getByText("2 need attention")).toBeVisible();
  });

  it("says folded how many saves wait, beside what needs the person", () => {
    const line = (path: string, problem: WriteBackProblem) => ({
      path,
      escaped: null,
      problem,
      sentence: `Sentence of ${problem}.`,
    });
    const { unmount } = show({
      writeBack: { ...writeBack, problems: [line("a.md", "waitingForNetwork")] },
    });
    expect(screen.getByText("1 waiting")).toBeVisible();
    expect(screen.queryByText(/attention/)).toBeNull();
    // Why it waits stands beside the folded line, in no alert.
    const why = { selector: "[role=status]" };
    expect(screen.getByText("Sentence of waitingForNetwork.", why)).toBeVisible();
    expect(screen.queryByRole("alert")).toBeNull();
    unmount();
    const second = show({
      writeBack: {
        ...writeBack,
        problems: [
          line("a.md", "waitingForNetwork"),
          line("a.md", "afterASave"),
          line("b.md", "afterASave"),
          line("c.md", "failed"),
          line("d", "movedAsNew"),
        ],
      },
    });
    expect(screen.getByText("2 waiting")).toBeVisible();
    expect(screen.getByText("1 needs attention")).toBeVisible();
    second.unmount();
    // What is still being written is no save that waits: it goes by itself in some seconds.
    show({ writeBack });
    expect(screen.queryByText(/waiting/)).toBeNull();
  });

  it("never folds away what is wrong with the drive or its folder as a whole", () => {
    show({
      error: "The drive cannot be read.",
      modeSentence: "It releases nothing until keeper is updated.",
      writeBack: { ...writeBack, warning: "The disk that holds this folder is not here." },
    });
    expect(screen.getByRole("alert")).toBeVisible();
    expect(screen.getByText("It releases nothing until keeper is updated.")).toBeVisible();
    expect(screen.getByText("The disk that holds this folder is not here.")).toBeVisible();
  });

  it("shows an ongoing look and counts held states even while folded", () => {
    const looking = "keeper looks at the files here first.";
    const { unmount } = render(
      <DriveCard
        folded
        onChanged={() => {}}
        card={{
          ...card,
          held: {
            toCheck: 1,
            coming: 1,
            missing: 2,
            back: 3,
            unread: 1,
            lines: [],
            looking,
            choiceToken: "sha256:test",
          },
        }}
        busy={false}
        onReleaseNow={() => {}}
      />,
    );
    expect(screen.getByText(looking)).toBeVisible();
    expect(screen.getByText("5 need attention")).toBeVisible();
    fireEvent.click(screen.getByText(COUNT));
    expect(screen.getAllByText(looking)).toHaveLength(1);
    unmount();
  });

  it("offers Remove it here on openUnknown lines in DriveCard and calls onChanged", async () => {
    const onChanged = vi.fn();
    render(
      <DriveCard
        card={makeDriveCard({
          writeBack: {
            domain: "acme",
            drive: "Shared",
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
        })}
        busy={false}
        onReleaseNow={vi.fn()}
        onChanged={onChanged}
      />,
    );

    const removeButton = screen.getByRole("button", {
      name: `${REMOVE_DELETED_HERE_LABEL}: notes/gone.md`,
    });
    expect(
      screen.queryByRole("button", { name: `${REMOVE_DELETED_HERE_LABEL}: notes/failed.md` }),
    ).toBeNull();
    fireEvent.click(removeButton);
    await waitFor(() =>
      expect(filesRemoveDeletedHere).toHaveBeenCalledWith("acme", "Shared", "notes/gone.md"),
    );
    await waitFor(() => expect(onChanged).toHaveBeenCalledTimes(1));
  });

  it("keeps an unmarkable disk warning visible while folded and counts an unlistable folder as needing attention", () => {
    const unmarkable =
      "/Volumes/Stick: keeper could not mark this disk (it may be read-only). Files missing from this disk are not deleted from the drive until it can be marked, or until you delete them in keeper. Changed files are still sent.";
    const unlistable =
      "keeper cannot look inside this folder, and a file missing from this disk may have been moved into it. Files missing from this disk are not deleted from the drive until this folder can be read, or until you delete them in keeper.";
    show({
      writeBack: {
        ...writeBack,
        warning: unmarkable,
        problems: [
          {
            path: "Docs/Private",
            escaped: null,
            problem: "unlistable",
            sentence: unlistable,
          },
        ],
      },
    });

    expect(screen.getByText(unmarkable)).toBeVisible();
    expect(screen.getByText("1 needs attention")).toBeVisible();
    expect(screen.queryByText(/waiting/)).toBeNull();
    fireEvent.click(screen.getByText(COUNT));
    expect(screen.getByText("Docs/Private")).toBeVisible();
    expect(screen.getByText(unlistable)).toBeVisible();
  });
});
