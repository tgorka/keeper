/** The corner of a tablet's wide map: the way to the menu, and one page for one press. */
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { ShelfFailure } from "@/lib/keeperbook/shelf";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { leadingDrawerStore } from "@/lib/stores/leading-drawer";
import MapCorner from "./map-corner";

const seen = vi.hoisted(() => ({ split: true, drives: vi.fn(), make: vi.fn() }));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));
vi.mock("@/hooks/use-shell-layout", () => ({ useShellLayout: () => ({ split: seen.split }) }));
vi.mock("@/components/keeperbook/shelf-host", () => ({
  keeperbookShelf: () => ({ drives: seen.drives }),
}));
vi.mock("@/lib/keeperbook/open-in-keeperbook", () => ({ newInKeeperbook: seen.make }));

const AT = [{ server: "s", domain: "alpha", node: "n1" }];
const NEW = { name: "New Keeperbook page" };
const refuse = vi.fn();
const draw = () => render(<MapCorner at={AT} onRefuse={refuse} />);

beforeEach(() => {
  seen.split = true;
  seen.drives.mockReset().mockResolvedValue([{ server: "s", domain: "alpha", drive: "main" }]);
  seen.make.mockReset().mockResolvedValue(undefined);
  refuse.mockReset();
  capabilitiesStore.setState({ capabilities: { ...DEFAULT_CAPABILITIES, notes: true } });
});
afterEach(() => {
  leadingDrawerStore.getState().close();
  capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES });
});

it("is not there where the shell has its own bar", async () => {
  seen.split = false;
  const { container } = draw();
  await act(async () => {});
  expect(container).toBeEmptyDOMElement();
});

it("opens the menu", () => {
  draw();
  fireEvent.click(screen.getByRole("button", { name: "Open the menu" }));
  expect(leadingDrawerStore.getState().isOpen).toBe(true);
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
});
