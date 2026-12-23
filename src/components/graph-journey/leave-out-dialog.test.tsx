/** "Leave out of the search…" in a stone's menu, over the real map (E02-REQ-25). */
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { LeftOutPort } from "@/hooks/use-left-out";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import type { SearchLeftOutVm } from "@/lib/ipc/gen/SearchLeftOutVm";
import type { SearchPlaceVm } from "@/lib/ipc/gen/SearchPlaceVm";
import { RIVER_DRIVES, RIVER_IDS } from "../../../dev/river-fixture";
import { riverTransport } from "../../../dev/river-transport";
import RiverView from "./river-view";
import type { JourneyShell } from "./shell-port";

const PLACE: SearchPlaceVm = { folder: "10-notes", leaves: "all", above: null, files: 1_240 };
const vm = (place: SearchPlaceVm | null, more: Partial<SearchLeftOutVm> = {}): SearchLeftOutVm => ({
  domain: "tgdrive",
  displayName: "Mine",
  from: "nobody",
  lines: [],
  maxMb: 16,
  fixed: null,
  said: null,
  saving: false,
  place,
  ...more,
});

const port = { read: vi.fn<LeftOutPort["read"]>(), change: vi.fn<LeftOutPort["change"]>() };
const shell: JourneyShell = {
  openWindow: vi.fn(),
  LeafViewer: () => null,
  leftOut: port,
};
const LABEL = "Leave out of the search…";

/** The stone `title`, once it has the marks of every drive that has it. */
const stone = (title: string, drives: number) =>
  [...document.querySelectorAll<HTMLElement>("[data-stone]")].find(
    (one) =>
      one.querySelector(".journey-title-text")?.textContent === title &&
      (drives === 1 || one.querySelectorAll(".journey-title [data-drive]").length === drives),
  );

async function menu(with_: JourneyShell = shell, drives = [RIVER_DRIVES[0]], title = "Notes") {
  resetCoreClientForTest(createCoreClient(riverTransport({ domains: drives })));
  render(<RiverView shell={with_} />);
  await waitFor(() => expect(stone(title, drives.length)).toBeDefined());
  const on = stone(title, drives.length) as HTMLElement;
  fireEvent.contextMenu(on, { clientX: 200, clientY: 180 });
  return screen.findByRole("menu");
}
async function dialog() {
  fireEvent.click(within(await menu()).getByRole("menuitem", { name: LABEL }));
  return within(await screen.findByRole("dialog", { name: "How “Notes” is searched" }));
}

beforeEach(() => {
  port.read.mockReset().mockResolvedValue([vm(PLACE)]);
  port.change.mockReset().mockResolvedValue(vm({ ...PLACE, leaves: "words" }));
});
afterEach(() => resetCoreClientForTest());

describe("a stone's menu", () => {
  it("leaves its folder out, and says how many files that is", async () => {
    const it = await dialog();
    expect(await it.findByText("10-notes, 1,240 files")).toBeInTheDocument();
    expect(port.read).toHaveBeenLastCalledWith("tgdrive", RIVER_IDS.notes);
    expect(it.getByRole("radio", { name: "Searched in full" })).toBeChecked();
    const save = it.getByRole("button", { name: "Save" });
    expect(save).toBeDisabled();
    fireEvent.click(it.getByRole("radio", { name: "Found by its words, not its meaning" }));
    fireEvent.click(save);
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(port.change).toHaveBeenCalledWith(
      "tgdrive",
      { kind: "line", line: "10-notes", leaves: "words" },
      RIVER_IDS.notes,
    );
  });

  it("stays open with what was refused, and Escape closes it", async () => {
    const said = "Not saved. Only the owner of this drive can change what it leaves out.";
    port.change.mockResolvedValue(vm(PLACE, { said }));
    const it = await dialog();
    fireEvent.click(await it.findByRole("radio", { name: "Found by its name only" }));
    fireEvent.click(it.getByRole("button", { name: "Save" }));
    expect(await it.findByRole("status")).toHaveTextContent(said);
    await waitFor(() => expect(it.getByRole("button", { name: "Close" })).toHaveFocus());
    expect(it.getByRole("radio", { name: "Searched in full" })).toBeChecked();
    fireEvent.keyDown(window, { key: "Escape" });
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("closes while the server is still asked", async () => {
    port.change.mockReturnValue(new Promise(() => {}));
    const it = await dialog();
    fireEvent.click(await it.findByRole("radio", { name: "Found by its name only" }));
    fireEvent.click(it.getByRole("button", { name: "Save" }));
    fireEvent.click(it.getByRole("button", { name: "Close" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("offers no more than a folder above it leaves", async () => {
    const above = { line: "files", leaves: "words" as const, files: 9 };
    port.read.mockResolvedValue([vm({ ...PLACE, leaves: "words", above })]);
    const it = await dialog();
    expect(await it.findByText(/^files is left out already/)).toBeInTheDocument();
    expect(it.getByRole("radio", { name: "Searched in full" })).toBeDisabled();
    expect(it.getByRole("radio", { name: "Found by its name only" })).toBeEnabled();
  });

  it("has nothing to choose for temp", async () => {
    const temp = "temp is never searched, and no setting changes that.";
    port.read.mockResolvedValue([vm({ ...PLACE, folder: "temp", leaves: "nothing" })]);
    const it = await dialog();
    expect(await it.findByText(temp)).toBeInTheDocument();
    expect(it.queryByRole("radio")).toBeNull();
    expect(it.queryByRole("button", { name: "Save" })).toBeNull();
  });

  it("asks which drive where several have the stone", async () => {
    port.read.mockImplementation(async (domain) => [
      vm({ ...PLACE, folder: `${domain}/agents` }, { domain: domain ?? "" }),
    ]);
    const both = await menu(shell, RIVER_DRIVES.slice(0, 2), "Agents");
    fireEvent.click(within(both).getByRole("menuitem", { name: LABEL }));
    const it = within(await screen.findByRole("dialog"));
    expect(await it.findByText("tgdrive/agents, 1,240 files")).toBeInTheDocument();
    fireEvent.click(it.getByRole("radio", { name: "neuradrive" }));
    expect(await it.findByText("neuradrive/agents, 1,240 files")).toBeInTheDocument();
  });

  it("says nothing of it where the shell cannot, as in a node's own window", async () => {
    const { leftOut: _, ...without } = shell;
    expect(within(await menu(without)).queryByRole("menuitem", { name: LABEL })).toBeNull();
  });
});
