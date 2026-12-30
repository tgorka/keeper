import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

const filesHeldChoose = vi.fn();
const filesRevealHere = vi.fn();
vi.mock("@/lib/ipc/client", () => ({
  filesHeldChoose: (...args: unknown[]) => filesHeldChoose(...args),
  filesRevealHere: (...args: unknown[]) => filesRevealHere(...args),
  frontendErrorReport: vi.fn().mockResolvedValue(undefined),
}));
const capabilities = { revealInFileManager: true };
vi.mock("@/lib/stores/capabilities", () => ({
  useCapabilitiesStore: (pick: (s: { capabilities: typeof capabilities }) => unknown) =>
    pick({ capabilities }),
}));

import type { HeldLineVm } from "@/lib/ipc/gen/HeldLineVm";
import type { HeldVm } from "@/lib/ipc/gen/HeldVm";
import { HELD_LOOSE_NOTE, HELD_REMOVE_NOTE, HeldFiles } from "./held-files";

const line = (path: string, why: HeldLineVm["why"]): HeldLineVm => ({
  path,
  why,
  sentence: `about ${path}`,
});
const show = (held: Partial<HeldVm> | null | undefined, onChanged = vi.fn()) => {
  const none = {
    toCheck: 0,
    coming: 0,
    missing: 0,
    back: 0,
    unread: 0,
    lines: [],
    looking: null,
    choiceToken: "sha256:initial",
  };
  const all = held && { ...none, ...held };
  return {
    onChanged,
    ...render(<HeldFiles domain="main" drive="notes" held={all} onChanged={onChanged} />),
  };
};
const press = (name: string | RegExp) => fireEvent.click(screen.getByRole("button", { name }));

describe("what a drive has to check after the computer stopped", () => {
  beforeEach(() => {
    filesHeldChoose.mockReset().mockResolvedValue(1);
    filesRevealHere.mockReset().mockResolvedValue(undefined);
    capabilities.revealInFileManager = true;
  });

  it("shows nothing where nothing is held, nor from a keeper that does not know of it", () => {
    expect(show(null).container).toBeEmptyDOMElement();
    expect(show(undefined).container).toBeEmptyDOMElement();
  });

  it("says that nothing was sent, and does with one file as the person chose", async () => {
    const { onChanged } = show({ toCheck: 1, lines: [line("a.md", "differs")] });
    expect(screen.getByText("1 file to check")).toBeVisible();
    expect(screen.getByText(/keeper has not sent it\. Nothing was changed\./)).toBeVisible();
    expect(screen.getByText("about a.md")).toBeVisible();
    expect(screen.queryByRole("button", { name: /for all/ })).toBeNull();
    press("Use the drive's version: a.md");
    await waitFor(() => expect(onChanged).toHaveBeenCalledOnce());
    expect(filesHeldChoose).toHaveBeenLastCalledWith("main", "notes", "a.md", "theirs", null);
    press("Send mine: a.md");
    await waitFor(() => expect(onChanged).toHaveBeenCalledTimes(2));
    expect(filesHeldChoose).toHaveBeenLastCalledWith("main", "notes", "a.md", "mine", null);
    press("Show: a.md");
    expect(filesRevealHere).toHaveBeenCalledWith("main", "notes", "a.md");
  });

  it("removes what the drive has moved or deleted, and says so", async () => {
    capabilities.revealInFileManager = false;
    show({ toCheck: 2, lines: [line("a.md", "stray"), line("b", "folder")] });
    expect(screen.getByText(new RegExp(HELD_REMOVE_NOTE))).toBeVisible();
    expect(screen.queryByRole("button", { name: /Show/ })).toBeNull();
    press("Remove it here: a.md");
    await waitFor(() =>
      expect(filesHeldChoose).toHaveBeenCalledWith("main", "notes", "a.md", "theirs", null),
    );
  });

  it("asks once more before all of them are sent, and counts all, not those listed", async () => {
    const { onChanged } = show({
      toCheck: 130,
      lines: [line("a.md", "differs"), line("b.md", "differs")],
      choiceToken: "sha256:batch-130",
    });
    expect(screen.getByText("and 128 more, listed when these are done")).toBeVisible();
    press("Send mine for all: 130 files, notes");
    expect(filesHeldChoose).not.toHaveBeenCalled();
    const sure = screen.getByRole("group", { name: "Send 130 files, notes?" });
    expect(sure).toHaveTextContent("everybody gets the damaged file");
    fireEvent.click(within(sure).getByRole("button", { name: "Not now: notes" }));
    expect(screen.queryByRole("group")).toBeNull();
    press("Send mine for all: 130 files, notes");
    press("Send 130 files: notes");
    await waitFor(() => expect(onChanged).toHaveBeenCalledOnce());
    expect(filesHeldChoose).toHaveBeenLastCalledWith(
      "main",
      "notes",
      null,
      "mine",
      "sha256:batch-130",
    );
    press("Use the drive's version for all: 130 files, notes");
    await waitFor(() => expect(onChanged).toHaveBeenCalledTimes(2));
    expect(filesHeldChoose).toHaveBeenLastCalledWith(
      "main",
      "notes",
      null,
      "theirs",
      "sha256:batch-130",
    );
  });

  it("keeps the reviewed token if a 1-for-1 swap replaces the list before confirmation", async () => {
    const first: HeldVm = {
      toCheck: 2,
      coming: 0,
      missing: 0,
      back: 0,
      unread: 0,
      lines: [line("b.md", "differs"), line("c.md", "differs")],
      looking: null,
      choiceToken: "sha256:before-swap",
    };
    const swapped: HeldVm = {
      ...first,
      lines: [line("c.md", "differs"), line("incoming.md", "loose")],
      choiceToken: "sha256:after-swap",
    };
    const onChanged = vi.fn();
    filesHeldChoose.mockResolvedValue(0);
    const view = render(
      <HeldFiles domain="main" drive="notes" held={first} onChanged={onChanged} />,
    );
    press("Send mine for all: 2 files, notes");
    view.rerender(<HeldFiles domain="main" drive="notes" held={swapped} onChanged={onChanged} />);
    press("Send 2 files: notes");
    await waitFor(() => expect(onChanged).toHaveBeenCalledOnce());
    expect(filesHeldChoose).toHaveBeenLastCalledWith(
      "main",
      "notes",
      null,
      "mine",
      "sha256:before-swap",
    );
  });

  it("keeps what is on its way on the list, with what went wrong, and lets a person send theirs", async () => {
    show({ coming: 1, lines: [line("a.md", "copy")] });
    expect(screen.getByText(/^The drive's version of 1 file is on its way here\./)).toBeVisible();
    expect(screen.getByText("about a.md")).toBeVisible();
    press("Send mine: a.md");
    await waitFor(() =>
      expect(filesHeldChoose).toHaveBeenCalledWith("main", "notes", "a.md", "mine", null),
    );
  });

  it("says how far the look is, and offers no choice before it is done", () => {
    const looking = "keeper looks at the files here first. 12 files are left.";
    const lines = [line("a.md", "differs"), line("b.md", "copy")];
    show({ toCheck: 1, coming: 1, missing: 1, lines, looking });
    expect(screen.getByText("about b.md")).toBeVisible();
    expect(screen.getByText(looking)).toBeVisible();
    expect(screen.getByText(/^1 file is missing/)).toBeVisible();
    expect(screen.queryByText(/to check/)).toBeNull();
    expect(screen.queryByRole("button")).toBeNull();
  });

  it("offers no drive's version for a file that has another name now", () => {
    show({ toCheck: 1, lines: [line("b.md", "loose")] });
    expect(screen.getAllByRole("button").map((one) => one.textContent)).toEqual([
      "Send mine",
      "Show",
    ]);
  });

  it("says that one with another name stays when the drive's version is used for all", async () => {
    const lines = [line("a.md", "differs"), line("b.md", "loose")];
    const { onChanged, unmount } = show({
      toCheck: 2,
      lines,
      choiceToken: "sha256:mixed-two",
    });
    expect(HELD_LOOSE_NOTE).toBe("One this device does not have a version of stays on this list.");
    expect(HELD_LOOSE_NOTE).not.toContain("the drive has no version");
    expect(screen.getByText(new RegExp(HELD_LOOSE_NOTE))).toBeVisible();
    filesHeldChoose.mockResolvedValue(0);
    press("Use the drive's version for all: 2 files, notes");
    // By now they are others: the card is read again, and the person told.
    await waitFor(() => expect(onChanged).toHaveBeenCalledOnce());
    expect(filesHeldChoose).toHaveBeenLastCalledWith(
      "main",
      "notes",
      null,
      "theirs",
      "sha256:mixed-two",
    );
    unmount();
    show({ toCheck: 2, lines: [line("a.md", "loose"), line("b.md", "loose")] });
    expect(screen.queryByRole("button", { name: /Use the drive's version/ })).toBeNull();
    expect(screen.getByRole("button", { name: /^Send mine for all/ })).toBeVisible();
  });

  it("says which files cannot be read, and shows them", () => {
    show({ unread: 2, lines: [line("a.md", "unread"), line("b.md", "unread")] });
    expect(screen.getByText("2 files cannot be read, so keeper has not sent them.")).toBeVisible();
    press("Show: b.md");
    expect(filesRevealHere).toHaveBeenCalledWith("main", "notes", "b.md");
  });

  it("says what is missing, and what was fetched again until it was read", async () => {
    show({ missing: 4, back: 12, lines: [line("a.md", "missing"), line("b.md", "back")] });
    expect(screen.getByText(/^4 files are missing and will be fetched/)).toBeVisible();
    expect(screen.getByText(/^12 missing files were fetched again\./)).toBeVisible();
    expect(screen.getByRole("list", { name: "4 files missing: notes" })).toHaveTextContent(
      "about a.md",
    );
    expect(screen.queryByText(/to check/)).toBeNull();
    press("OK: 12 files fetched again, notes");
    await waitFor(() =>
      expect(filesHeldChoose).toHaveBeenCalledWith("main", "notes", null, "read", null),
    );
  });
});
