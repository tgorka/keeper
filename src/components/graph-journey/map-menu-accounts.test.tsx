/** Options waits for the accounts' group before it stands (all-in-river E04-REQ-03): nothing comes in under the pointer later. */
import { act, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { MenuPartProps } from "./context-menu";
import { accountsPart, MapMenu, type MapMenuState } from "./map-menu";
import type { JourneyShell } from "./shell-port";

const Group = ({ leave }: MenuPartProps) => (
  <button type="button" role="menuitem" onClick={() => leave(() => {})}>
    @garden:example.org
  </button>
);
type Group = Awaited<ReturnType<NonNullable<JourneyShell["accounts"]>>>;

/** A loader that answers when the test says so. */
function slow() {
  const asked: { come(): Promise<void>; fail(): Promise<void> }[] = [];
  const load = vi.fn(
    () =>
      new Promise<Group>((resolve, reject) => {
        asked.push({
          come: () => act(async () => resolve(Group)),
          fail: () => act(async () => reject(new Error("no such chunk"))),
        });
      }),
  );
  return { load, asked };
}

const options = (load: NonNullable<JourneyShell["accounts"]>): MapMenuState => ({
  x: 0,
  y: 0,
  label: "Options",
  entries: () => [
    { kind: "item", id: "above", label: "Commands", onSelect: () => {} },
    { kind: "awaited", id: "map-accounts", part: accountsPart(load) },
    { kind: "item", id: "below", label: "Motion", onSelect: () => {} },
  ],
});
const rows = () => screen.queryAllByRole("menuitem").map((row) => row.textContent);

afterEach(() => vi.restoreAllMocks());

describe("Options and the accounts' group", () => {
  it("stands once the group is here, whole, and from then on at once", async () => {
    const { load, asked } = slow();
    const view = render(<MapMenu menu={options(load)} onClose={() => {}} />);
    expect(screen.queryByRole("menu")).toBeNull();
    await asked[0].come();
    expect(rows()).toEqual(["Commands", "@garden:example.org", "Motion"]);

    view.rerender(<MapMenu menu={null} onClose={() => {}} />);
    expect(screen.queryByRole("menu")).toBeNull();
    view.rerender(<MapMenu menu={options(load)} onClose={() => {}} />);
    expect(rows()).toEqual(["Commands", "@garden:example.org", "Motion"]);
    expect(load).toHaveBeenCalledTimes(1);
  });

  it.each([
    ["Escape", () => fireEvent.keyDown(document.body, { key: "Escape" })],
    ["another press", () => fireEvent.pointerDown(document.body)],
  ])("is taken back by %s while it waits", async (_, takeBack) => {
    const { load, asked } = slow();
    const onClose = vi.fn();
    const view = render(<MapMenu menu={options(load)} onClose={onClose} />);
    takeBack();
    expect(onClose).toHaveBeenCalledTimes(1);
    view.rerender(<MapMenu menu={null} onClose={onClose} />);
    await asked[0].come();
    expect(screen.queryByRole("menu")).toBeNull();
  });

  it("stands without a group that did not come, says so in its place, and the next one asks again", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const { load, asked } = slow();
    const view = render(<MapMenu menu={options(load)} onClose={() => {}} />);
    await asked[0].fail();
    expect(rows()).toEqual([
      "Commands",
      "Your accountsThey did not load. Open this menu again.",
      "Motion",
    ]);
    expect(screen.getByRole("menuitem", { name: "Your accounts" })).toHaveAttribute(
      "aria-disabled",
      "true",
    );
    // It is not asked for over and over while the menu stands.
    expect(load).toHaveBeenCalledTimes(1);

    view.rerender(<MapMenu menu={options(load)} onClose={() => {}} />);
    expect(load).toHaveBeenCalledTimes(2);
    await asked[1].come();
    expect(rows()).toEqual(["Commands", "@garden:example.org", "Motion"]);
  });
});
