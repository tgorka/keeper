/** The pen's settings on a tablet's map: the page's own choices, one press of a finger away, whatever "Pen only" says. */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { freshDevice } from "@/components/keeperbook/page/test/open-page";
import { createPageTools } from "@/lib/keeperbook/ui/page-tools";
import {
  changePreferences,
  forgetPreferencesForTest,
  readPreferences,
} from "@/lib/keeperbook/ui/preferences";
import { forgetPenOnlyForTest, isPenOnly, setPenOnly } from "@/lib/pen-only";
import { setMapBarSlot } from "@/lib/stores/map-bar";
import { platformStore } from "@/lib/stores/platform";
import MapCorner from "./map-corner";

const seen = vi.hoisted(() => ({ wide: true }));
vi.mock("./offline-word", () => ({ useOfflineWord: () => null }));
vi.mock("@/components/keeperbook/canvas/page-surface", () => ({ PageSurface: () => null }));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));
vi.mock("@/hooks/use-wide-map", () => ({ useWideMap: () => seen.wide }));
vi.mock("@/components/keeperbook/shelf-host", () => ({
  keeperbookShelf: () => ({ drives: async () => [], subscribe: () => () => {} }),
}));

const row = vi.fn();
const draw = () =>
  render(
    <section className="journey-view">
      <MapCorner drives={[]} at={[]} onRefuse={() => {}} />
      <div className="journey-stage">
        <button type="button" onClick={row}>
          Row
        </button>
      </div>
    </section>,
  );
const device = (tablet: boolean) =>
  platformStore.getState().applySnapshot({ urlForm: "scheme", tablet, disclosure: null });
const button = () => screen.getByRole("button", { name: "Pen settings", hidden: true });
const panel = () => screen.queryByRole("dialog", { name: "Pen settings" });
const inIt = (name: string) =>
  within(screen.getByRole("dialog", { name: "Pen settings" })).getByRole("button", { name });

const say = (target: Element, type: string, more: object = {}) => {
  const event = new MouseEvent(type, { bubbles: true, cancelable: true });
  for (const [name, value] of Object.entries({ pointerId: 7, ...more })) {
    Object.defineProperty(event, name, { value });
  }
  act(() => void target.dispatchEvent(event));
};
/** One press of a finger, as a browser tells it. */
const touch = (target: Element) => {
  const by = { pointerType: "touch" };
  for (const type of ["pointerdown", "touchstart", "pointerup"]) say(target, type, by);
  say(target, "click", { ...by, detail: 1 });
};
const opened = async () => {
  touch(button());
  await waitFor(() => expect(panel()).not.toBeNull());
  // The press beside it is listened for a moment after it opened.
  await act(async () => void (await new Promise((done) => setTimeout(done, 5))));
};

let bar: HTMLElement;
beforeEach(() => {
  freshDevice();
  device(true);
  seen.wide = true;
  bar = document.createElement("header");
  document.body.append(bar);
});
afterEach(() => {
  act(() => setMapBarSlot(null));
  bar.remove();
  device(false);
  forgetPenOnlyForTest();
  forgetPreferencesForTest();
  vi.clearAllMocks();
});

// The first here: once it has come it is kept.
it("says so when the panel does not come, and the next press asks again", async () => {
  vi.doMock("./map-pen-settings", () => Promise.reject(new Error("gone")));
  const refuse = vi.fn();
  render(<MapCorner drives={[]} at={[]} onRefuse={refuse} />);
  touch(button());
  await waitFor(() => expect(refuse).toHaveBeenCalledTimes(1));
  expect(refuse).toHaveBeenCalledWith("keeper could not open the pen settings. Try again.");
  expect(button()).toHaveAttribute("aria-expanded", "false");
  vi.doUnmock("./map-pen-settings");
  await opened();
});

it("is there on a tablet alone", () => {
  device(false);
  draw();
  expect(screen.queryByRole("button", { name: "Pen settings" })).toBeNull();
  expect(screen.getByRole("button", { name: "Pen only" })).toBeVisible();
});

it("has the page's settings in their order, and never Draw with finger", async () => {
  draw();
  await opened();
  const names = within(screen.getByRole("dialog"))
    .getAllByRole("button")
    .map((one) => one.getAttribute("aria-label"));
  expect(names).toHaveLength(1 + 3 + 8 + 6 + 4);
  expect(names.slice(-4)).toEqual([
    "Hold for shapes",
    "Left-handed",
    "Hide tools while writing",
    "Pen only",
  ]);
  expect(screen.queryByRole("button", { name: "Draw with finger" })).toBeNull();
});

it("changes the page that is open, and shows what that page changes", async () => {
  const tools = createPageTools("device");
  const stop = tools.getState().follow("device");
  draw();
  await opened();
  fireEvent.click(inIt("Pen 2"));
  fireEvent.click(inIt("Green"));
  fireEvent.click(inIt("Width 5"));
  fireEvent.click(inIt("Left-handed"));
  const { preferences } = tools.getState();
  expect(preferences).toMatchObject({ pen: 1, leftHanded: true });
  expect(preferences.pens[1]).toEqual({ ink: "green", width: 5 });
  act(() => {
    tools.getState().choosePen(2);
    tools.getState().prefer({ shapeHold: false });
  });
  expect(inIt("Pen 3")).toHaveAttribute("aria-pressed", "true");
  expect(inIt("Red")).toHaveAttribute("aria-pressed", "true");
  expect(inIt("Hold for shapes")).toHaveAttribute("aria-pressed", "false");
  stop();
});

describe("with Pen only on", () => {
  beforeEach(() => setPenOnly(true));

  it.each([
    ["in the wide map's corner", true],
    ["in the bar of a map held upright", false],
  ])("a finger opens, uses and closes it %s", async (_, wide) => {
    seen.wide = wide;
    if (!wide) setMapBarSlot(bar);
    draw();
    expect(bar.contains(button())).toBe(!wide);
    await opened();
    expect(button()).toHaveAttribute("aria-expanded", "true");
    touch(inIt("Left-handed"));
    expect(readPreferences().leftHanded).toBe(true);
    touch(inIt("Close"));
    expect(panel()).toBeNull();
    expect(button()).toHaveFocus();
    await opened();
    touch(inIt("Pen only"));
    expect(isPenOnly()).toBe(false);
    touch(button());
    expect(panel()).toBeNull();
  });

  it("closes for a press beside it, but not for the hand beside the pen", async () => {
    draw();
    await opened();
    // It covers the map, which takes no press meanwhile, whoever makes it.
    const beside = document.querySelector("[data-popover-cover]") as Element;
    say(beside, "pointermove", { pointerId: 9, pointerType: "pen", buttons: 0, pressure: 0 });
    touch(beside);
    expect(panel()).not.toBeNull();
    // The pen has gone.
    act(() => void window.dispatchEvent(new Event("blur")));
    say(beside, "pointerdown", { pointerType: "touch" });
    expect(panel()).not.toBeNull();
    touch(beside);
    expect(panel()).toBeNull();
    expect(row).not.toHaveBeenCalled();
  });
});

it("takes the focus in, and gives it back with Escape", async () => {
  changePreferences({ pen: 1 });
  draw();
  await opened();
  expect(inIt("Pen 2")).toHaveFocus();
  fireEvent.keyDown(inIt("Pen 2"), { key: "Escape" });
  expect(panel()).toBeNull();
  expect(button()).toHaveFocus();
});

it("follows the bar when the tablet is turned", async () => {
  const { rerender } = draw();
  await opened();
  seen.wide = false;
  act(() => setMapBarSlot(bar));
  rerender(
    <section className="journey-view">
      <MapCorner drives={[]} at={[]} onRefuse={() => {}} />
    </section>,
  );
  expect(panel()).not.toBeNull();
  expect(bar.contains(button())).toBe(true);
});

// The last here: from then on the panel would come with a memory of its own.
it("does not bring back what another window has set", async () => {
  draw();
  await opened();
  vi.resetModules();
  const other = await import("@/lib/keeperbook/ui/preferences");
  other.changePreferences({ hideWhileWriting: false });
  fireEvent.click(inIt("Left-handed"));
  expect(readPreferences()).toMatchObject({ hideWhileWriting: false, leftHanded: true });
  other.changePreferences({ shapeHold: false });
  act(() => void window.dispatchEvent(new Event("focus")));
  expect(inIt("Hold for shapes")).toHaveAttribute("aria-pressed", "false");
});
