import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

const filesHeldChoose = vi.fn();
const filesRevealHere = vi.fn();
vi.mock("@/lib/ipc/client", () => ({
  filesHeldChoose: (...args: unknown[]) => filesHeldChoose(...args),
  filesRevealHere: (...args: unknown[]) => filesRevealHere(...args),
}));
const capabilities = { revealInFileManager: true };
vi.mock("@/lib/stores/capabilities", () => ({
  useCapabilitiesStore: (pick: (s: { capabilities: typeof capabilities }) => unknown) =>
    pick({ capabilities }),
}));

import type { HeldLineVm } from "@/lib/ipc/gen/HeldLineVm";
import type { HeldVm } from "@/lib/ipc/gen/HeldVm";
import { HELD_REMOVE_NOTE, HeldFiles } from "./held-files";

const line = (path: string, why: HeldLineVm["why"]): HeldLineVm => ({
  path,
  why,
  sentence: `about ${path}`,
});
const show = (held: Partial<HeldVm> | null | undefined, onChanged = vi.fn()) => {
  const none = { toCheck: 0, coming: 0, missing: 0, back: 0, unread: 0, lines: [], looking: null };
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
    expect(filesHeldChoose).toHaveBeenLastCalledWith("main", "notes", "a.md", "theirs");
    press("Send mine: a.md");
    await waitFor(() => expect(onChanged).toHaveBeenCalledTimes(2));
    expect(filesHeldChoose).toHaveBeenLastCalledWith("main", "notes", "a.md", "mine");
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
      expect(filesHeldChoose).toHaveBeenCalledWith("main", "notes", "a.md", "theirs"),
    );
  });

  it("asks once more before all of them are sent, and counts all, not those listed", async () => {
    const { onChanged } = show({
      toCheck: 130,
      lines: [line("a.md", "differs"), line("b.md", "differs")],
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
    expect(filesHeldChoose).toHaveBeenLastCalledWith("main", "notes", null, "mine");
    press("Use the drive's version for all: 130 files, notes");
    await waitFor(() => expect(onChanged).toHaveBeenCalledTimes(2));
    expect(filesHeldChoose).toHaveBeenLastCalledWith("main", "notes", null, "theirs");
  });

  it("keeps what is on its way on the list, with what went wrong, and lets a person send theirs", async () => {
    show({ coming: 1, lines: [line("a.md", "copy")] });
    expect(screen.getByText(/^The drive's version of 1 file is on its way here\./)).toBeVisible();
    expect(screen.getByText("about a.md")).toBeVisible();
    press("Send mine: a.md");
    await waitFor(() =>
      expect(filesHeldChoose).toHaveBeenCalledWith("main", "notes", "a.md", "mine"),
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
      expect(filesHeldChoose).toHaveBeenCalledWith("main", "notes", null, "read"),
    );
  });
});
