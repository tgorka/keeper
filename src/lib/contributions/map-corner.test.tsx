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
  const button = await within(bar).findByRole("button", { name: "New page" });
  expect(within(container).queryByRole("button")).toBeNull();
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
  const button = await screen.findByRole("button", NEW);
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
  fireEvent.click(await screen.findByRole("button", NEW));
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
  fireEvent.click(await screen.findByRole("button", NEW));
  await waitFor(() => expect(refuse).toHaveBeenCalledWith("Choose a drive to start writing."));
});

it("offers no page where no drive can be written", async () => {
  seen.drives.mockResolvedValue([]);
  draw();
  await act(async () => {});
  expect(screen.queryByRole("button", NEW)).toBeNull();
  // One that comes later is heard of, and so is the last one leaving.
  seen.drives.mockResolvedValue([{ server: "s", domain: "alpha", drive: "main" }]);
  act(() => {
    for (const tell of seen.told) tell();
  });
  expect(await screen.findByRole("button", NEW)).toBeInTheDocument();
});
