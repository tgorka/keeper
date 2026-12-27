/** The corner of a tablet's wide map: the way to the menu, and one page for one press. */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { ShelfFailure } from "@/lib/keeperbook/shelf";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { leadingDrawerStore } from "@/lib/stores/leading-drawer";
import { setMapBarSlot } from "@/lib/stores/map-bar";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import MapCorner from "./map-corner";

const seen = vi.hoisted(() => ({
  wide: true,
  drives: vi.fn(),
  make: vi.fn(),
  told: new Set<() => void>(),
  word: null as { name: string | null; says: string } | null,
  asked: vi.fn(),
}));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));
vi.mock("@/hooks/use-wide-map", () => ({ useWideMap: () => seen.wide }));
vi.mock("@/components/keeperbook/shelf-host", () => ({
  keeperbookShelf: () => ({
    drives: seen.drives,
    subscribe: (listener: () => void) => {
      seen.told.add(listener);
      return () => seen.told.delete(listener);
    },
  }),
}));
vi.mock("./offline-word", () => ({
  useOfflineWord: (...asked: unknown[]) => {
    seen.asked(...asked);
    return seen.word;
  },
}));
vi.mock("@/lib/keeperbook/open-in-keeperbook", () => ({ newInKeeperbook: seen.make }));

const AT = [{ server: "s", domain: "alpha", node: "n1" }];
const NEW = { name: "New page" };
const refuse = vi.fn();
const draw = () => render(<MapCorner drives={["alpha", "beta"]} at={AT} onRefuse={refuse} />);

beforeEach(() => {
  seen.wide = true;
  seen.word = null;
  primaryViewStore.getState().setView(RIVER_VIEW);
  seen.drives.mockReset().mockResolvedValue([{ server: "s", domain: "alpha", drive: "main" }]);
  seen.make.mockReset().mockResolvedValue(undefined);
  refuse.mockReset();
  capabilitiesStore.setState({ capabilities: { ...DEFAULT_CAPABILITIES, notes: true } });
});
afterEach(() => {
  leadingDrawerStore.getState().close();
  capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES });
});

it("has no buttons where the shell has its own bar, but the word of the servers", async () => {
  seen.wide = false;
  seen.word = { name: "beta", says: "is offline" };
  draw();
  await act(async () => {});
  expect(screen.queryByRole("button")).toBeNull();
  expect(screen.getByRole("status")).toHaveTextContent(/^beta ?is offline$/);
});

it("asks for the word of the drives one stands in, and is silent while there is none", () => {
  const { container } = draw();
  expect(seen.asked).toHaveBeenLastCalledWith(["alpha", "beta"], ["alpha"]);
  // Beside it stands what "Pen only" says of itself.
  expect(container.querySelector(".journey-corner > [role=status]")).toBeEmptyDOMElement();
});

it("gives the new page to a tablet's bar where that stands, and no second way to the menu", async () => {
  seen.wide = false;
  const bar = document.createElement("div");
  document.body.append(bar);
  setMapBarSlot(bar);
  const { container } = draw();
  const button = within(bar).getByRole("button", NEW);
  expect(within(container).queryByRole("button")).toBeNull();
  await waitFor(() => expect(button).toBeEnabled());
  fireEvent.click(button);
  expect(seen.make.mock.calls[0][0]).toBe(AT);
  await act(async () => {});
  act(() => setMapBarSlot(null));
  expect(bar).toBeEmptyDOMElement();
  bar.remove();
});

it("opens the menu, and has the focus as the map comes and once the menu closes", () => {
  draw();
  const menu = screen.getByRole("button", { name: "Open the menu" });
  expect(menu).toHaveFocus();
  fireEvent.click(menu);
  expect(leadingDrawerStore.getState().isOpen).toBe(true);
  menu.blur();
  act(() => leadingDrawerStore.getState().close());
  expect(menu).toHaveFocus();
});

it("makes one page for two presses, from where the person stands", async () => {
  let made = () => {};
  seen.make.mockImplementation(() => new Promise<void>((done) => (made = done)));
  draw();
  const button = screen.getByRole("button", NEW);
  await waitFor(() => expect(button).toBeEnabled());
  fireEvent.click(button);
  fireEvent.click(button);
  expect(button).toHaveAttribute("aria-busy", "true");
  expect(seen.make).toHaveBeenCalledTimes(1);
  expect(seen.make.mock.calls[0][0]).toBe(AT);
  await act(async () => made());
  expect(button).toHaveAttribute("aria-busy", "false");
});

it("tells the act when the person has left the map", async () => {
  const { unmount } = draw();
  const button = screen.getByRole("button", NEW);
  await waitFor(() => expect(button).toBeEnabled());
  fireEvent.click(button);
  const still = seen.make.mock.calls[0][2] as () => boolean;
  expect(still()).toBe(true);
  // The map stands a moment longer than the person does.
  act(() => primaryViewStore.getState().setView("inbox"));
  expect(still()).toBe(false);
  act(() => primaryViewStore.getState().setView(RIVER_VIEW));
  expect(still()).toBe(true);
  unmount();
  expect(still()).toBe(false);
});

it("says why there is no page, in the shelf's own words", async () => {
  seen.make.mockRejectedValue(new ShelfFailure("no_drive", "Choose a drive to start writing."));
  draw();
  const button = screen.getByRole("button", NEW);
  await waitFor(() => expect(button).toBeEnabled());
  fireEvent.click(button);
  await waitFor(() => expect(refuse).toHaveBeenCalledWith("Choose a drive to start writing."));
});

it.each([
  ["in the wide map's corner", true],
  ["in a tablet's bar", false],
])("shows New page at once %s while drives load, and enables it once one is ready", async (_, wide) => {
  seen.wide = wide;
  let answerDrives: (list: { server: string; domain: string; drive: string }[]) => void = () => {};
  seen.drives.mockImplementationOnce(
    () =>
      new Promise<{ server: string; domain: string; drive: string }[]>((resolve) => {
        answerDrives = resolve;
      }),
  );
  const bar = wide ? null : document.createElement("div");
  if (bar !== null) {
    document.body.append(bar);
    setMapBarSlot(bar);
  }
  try {
    const { rerender } = render(<MapCorner drives={[]} at={AT} onRefuse={refuse} />);
    const scope = bar === null ? screen : within(bar);
    // Present immediately before shelf.drives() resolves — never pops in later beside a finger.
    const button = scope.getByRole("button", NEW);
    expect(button).toBeDisabled();
    expect(button).toHaveAttribute("title", "Waiting for your drives.");
    expect(button).toHaveAttribute("aria-description", "Waiting for your drives.");
    fireEvent.click(button);
    expect(seen.make).not.toHaveBeenCalled();

    // First read finishes with no drives yet: stays visible and disabled with a clear reason.
    await act(async () => answerDrives([]));
    expect(button).toBeDisabled();
    expect(button).toHaveAttribute("title", "No drive is ready to write to yet.");
    expect(button).toHaveAttribute("aria-description", "No drive is ready to write to yet.");

    // As soon as drives arrive on the map, re-checks and enables cleanly in place.
    seen.drives.mockResolvedValue([{ server: "s", domain: "alpha", drive: "main" }]);
    rerender(<MapCorner drives={["alpha"]} at={AT} onRefuse={refuse} />);
    await waitFor(() => expect(button).toBeEnabled());
    expect(button).not.toHaveAttribute("title");
    expect(button).not.toHaveAttribute("aria-description");

    // And if the last writable drive leaves, stays in place and disables again, then enables on shelf news.
    seen.drives.mockResolvedValue([]);
    act(() => {
      for (const tell of seen.told) tell();
    });
    await waitFor(() => expect(button).toBeDisabled());
    expect(button).toHaveAttribute("title", "No drive is ready to write to yet.");
    seen.drives.mockResolvedValue([{ server: "s", domain: "alpha", drive: "main" }]);
    act(() => {
      for (const tell of seen.told) tell();
    });
    await waitFor(() => expect(button).toBeEnabled());
  } finally {
    if (bar !== null) {
      act(() => setMapBarSlot(null));
      bar.remove();
    }
  }
});

it("ignores an older slower shelf.drives() answer after a newer one already enabled New page", async () => {
  type DriveList = { server: string; domain: string; drive: string }[];
  let finishFirst: (list: DriveList) => void = () => {};
  let finishSecond: (list: DriveList) => void = () => {};
  seen.drives
    .mockImplementationOnce(() => new Promise<DriveList>((resolve) => (finishFirst = resolve)))
    .mockImplementationOnce(() => new Promise<DriveList>((resolve) => (finishSecond = resolve)));

  const { rerender } = render(<MapCorner drives={[]} at={AT} onRefuse={refuse} />);
  const button = screen.getByRole("button", NEW);
  expect(button).toBeDisabled();

  // Newer read starts when drives arrive and resolves first with a writable drive.
  rerender(<MapCorner drives={["alpha"]} at={AT} onRefuse={refuse} />);
  await act(async () => finishSecond([{ server: "s", domain: "alpha", drive: "main" }]));
  expect(button).toBeEnabled();

  // Stale first read finally finishes empty — must not revert New page back to disabled.
  await act(async () => finishFirst([]));
  expect(button).toBeEnabled();
  expect(button).not.toHaveAttribute("title");
});
