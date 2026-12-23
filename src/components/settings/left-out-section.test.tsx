import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { SearchLeftOutVm } from "@/lib/ipc/gen/SearchLeftOutVm";
import { LEFT_OUT_GENERAL, LEFT_OUT_TITLE, LeftOutSection } from "./left-out-section";

const ipc = vi.hoisted(() => ({ searchLeftOut: vi.fn(), searchLeaveOut: vi.fn() }));
vi.mock("@/lib/ipc/client", () => ipc);

const vm = (more: Partial<SearchLeftOutVm> = {}): SearchLeftOutVm => ({
  domain: "mine",
  displayName: "Mine",
  from: "drive",
  lines: [
    { line: "temp", leaves: "nothing", files: 18_204 },
    { line: "files/code", leaves: "words", files: 1 },
    { line: "files/gone", leaves: "name", files: null },
  ],
  maxMb: 16,
  fixed: null,
  said: null,
  saving: false,
  place: null,
  ...more,
});

beforeEach(() => {
  ipc.searchLeftOut.mockReset().mockResolvedValue([vm()]);
  ipc.searchLeaveOut.mockReset().mockResolvedValue(vm());
});

const drive = async (name = "Mine") =>
  within((await screen.findByRole("heading", { name })).closest("section") as HTMLElement);

describe("what the search leaves out, in Settings (E02-REQ-25)", () => {
  it("shows each line with its files, and temp with nothing to change", async () => {
    render(<LeftOutSection open />);
    const mine = await drive();
    const [temp, code, gone] = mine.getAllByRole("listitem");
    expect(temp).toHaveTextContent("temp18,204 filesNever searched");
    expect(within(temp).queryByRole("button")).toBeNull();
    expect(within(temp).queryByRole("combobox")).toBeNull();
    expect(code).toHaveTextContent("files/code1 file");
    expect(within(code).getByRole("combobox")).toHaveTextContent(
      "Found by its words, not its meaning",
    );
    expect(gone).toHaveTextContent("no such folder now");
  });

  it("sends each change and shows how the drive stands then", async () => {
    render(<LeftOutSection open />);
    const mine = await drive();
    ipc.searchLeaveOut.mockResolvedValue(
      vm({ lines: [{ line: "temp", leaves: "nothing", files: 0 }] }),
    );
    fireEvent.click(mine.getByRole("button", { name: "Search files/code again" }));
    await waitFor(() => expect(mine.getAllByRole("listitem")).toHaveLength(1));
    expect(ipc.searchLeaveOut).toHaveBeenLastCalledWith(
      "mine",
      { kind: "line", line: "files/code", leaves: "all" },
      null,
    );

    const field = mine.getByLabelText("Folder, or a tag as tag:life/health");
    fireEvent.change(field, { target: { value: " tag:life " } });
    fireEvent.click(mine.getByRole("button", { name: "Leave out" }));
    await waitFor(() => expect(field).toHaveValue(""));
    expect(ipc.searchLeaveOut).toHaveBeenLastCalledWith(
      "mine",
      { kind: "line", line: "tag:life", leaves: "words" },
      null,
    );

    const size = mine.getByLabelText("No meaning is read of a file larger than");
    fireEvent.change(size, { target: { value: "4" } });
    fireEvent.keyDown(size, { key: "Enter" });
    await waitFor(() =>
      expect(ipc.searchLeaveOut).toHaveBeenLastCalledWith(
        "mine",
        { kind: "maxMb", maxMb: 4 },
        null,
      ),
    );
  });

  it("says what was refused and keeps what was written", async () => {
    render(<LeftOutSection open />);
    const mine = await drive();
    const said = "temp is never searched, and no setting changes that.";
    ipc.searchLeaveOut.mockResolvedValue(vm({ said }));
    const field = mine.getByLabelText("Folder, or a tag as tag:life/health");
    fireEvent.change(field, { target: { value: "temp" } });
    fireEvent.click(mine.getByRole("button", { name: "Leave out" }));
    expect(await mine.findByRole("status")).toHaveTextContent(said);
    expect(field).toHaveValue("temp");
  });

  it("counts nothing until it is on screen", async () => {
    let show: () => void = () => {};
    vi.stubGlobal(
      "IntersectionObserver",
      class {
        constructor(told: (entries: { isIntersecting: boolean }[]) => void) {
          show = () => told([{ isIntersecting: true }]);
        }
        observe() {}
        disconnect() {}
      },
    );
    try {
      render(<LeftOutSection open />);
      await new Promise((resolve) => setTimeout(resolve, 20));
      expect(ipc.searchLeftOut).not.toHaveBeenCalled();
      act(() => show());
      expect((await drive()).getAllByRole("listitem")).toHaveLength(3);
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("asks again while a change is on its way", async () => {
    vi.useFakeTimers({ shouldAdvanceTime: true });
    try {
      render(<LeftOutSection open />);
      const mine = await drive();
      ipc.searchLeaveOut.mockResolvedValue(vm({ said: "Saving…", saving: true }));
      ipc.searchLeftOut.mockResolvedValue([vm({ said: "Not saved. Somebody else's." })]);
      fireEvent.click(mine.getByRole("button", { name: "Search files/code again" }));
      expect(await mine.findByRole("status")).toHaveTextContent("Saving…");
      await vi.advanceTimersByTimeAsync(1_100);
      await waitFor(() =>
        expect(mine.getByRole("status")).toHaveTextContent("Not saved. Somebody else's."),
      );
      expect(ipc.searchLeftOut).toHaveBeenLastCalledWith("mine", null);
    } finally {
      vi.useRealTimers();
    }
  });

  it("only shows the list nobody changes here, and says whose holds", async () => {
    const fixed = "Only the operator of your keeper server changes this list.";
    ipc.searchLeftOut.mockResolvedValue([
      vm({ from: "general" }),
      vm({ domain: "all", displayName: "Everyone", fixed }),
    ]);
    render(<LeftOutSection open />);
    expect((await drive()).getByText(LEFT_OUT_GENERAL)).toBeInTheDocument();
    const everyone = await drive("Everyone");
    expect(everyone.getByText(fixed)).toBeInTheDocument();
    expect(everyone.queryByRole("button")).toBeNull();
    expect(everyone.queryByRole("combobox")).toBeNull();
    expect(everyone.getByRole("spinbutton")).toBeDisabled();
  });

  it("is not there without a drive, and says so when it cannot be read", async () => {
    ipc.searchLeftOut.mockResolvedValue([]);
    const { container, unmount } = render(<LeftOutSection open />);
    await waitFor(() => expect(container).toBeEmptyDOMElement());
    unmount();
    ipc.searchLeftOut.mockRejectedValue({ message: "The service is older." });
    render(<LeftOutSection open />);
    expect(await screen.findByRole("alert")).toHaveTextContent("The service is older.");
    expect(screen.getByRole("heading", { name: LEFT_OUT_TITLE })).toBeInTheDocument();
  });
});
