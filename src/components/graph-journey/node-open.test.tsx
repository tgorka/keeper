/**
 * What a module opens itself (`node/open/v1`, D-77; graph-modules E03 S5), over the real River: the
 * press brings it, the map stands under it as it was, and closing it leads back to the row. What no
 * module opens is a file's viewer's, as before (E03-REQ-18).
 */
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { resetCoreClientForTest } from "@/lib/core";
import { back, crumbs, goTo, rig, river, settle, shellWith } from "@/test/river-map-rig";
import { HOME_DOMAIN, HOME_IDS } from "../../../dev/river-fixture";
import { docFixture, placesFixture, placesPort } from "../../../dev/river-places-fixture";
import type { PlaceRow } from "./places/contract";
import RiverView from "./river-view";
import type { JourneyShell, NodeOpenProps } from "./shell-port";

afterEach(() => {
  resetCoreClientForTest();
  vi.restoreAllMocks();
});

/** More recordings than the stone shows at once, each opened by its module. */
const ROWS: PlaceRow[] = Array.from({ length: 40 }, (_, at) => ({
  id: `r${at}`,
  title: `Call ${at}`,
  icon: "play",
  target: { to: "open", what: { module: "recordings", id: `r${at}`, title: `Call ${at}` } },
}));

function Viewer({ opened, onClose }: NodeOpenProps) {
  return (
    <div role="dialog" aria-label={opened.title}>
      <button type="button" onClick={onClose}>
        Close {opened.module} {opened.id}
      </button>
    </div>
  );
}

/** The settings of a drive, a folder of files. */
const FILES = { ...HOME_DOMAIN, node: HOME_IDS.settings };

async function openMap(shell: Partial<JourneyShell> = {}, focus?: typeof FILES) {
  rig();
  const places = placesFixture(0).map((place) =>
    place.id === "recordings" ? { ...place, face: { ...place.face, rows: ROWS } } : place,
  );
  const nodeOpen = vi.fn(async () => Viewer);
  const port = placesPort(places, docFixture(0));
  const whole = { ...shellWith(port), nodeOpen, ...shell };
  render(<RiverView shell={whole} focus={focus} />);
  await screen.findByRole("list", { name: `${focus ? "settings" : "All drives"} entries` });
  return { nodeOpen, shell: whole };
}
const pick = (at: number) =>
  document.querySelector<HTMLElement>(`[data-place-row="r${at}"]`) as HTMLElement;
const list = () => river().querySelector<HTMLElement>(".journey-face-scroller") as HTMLElement;
const map = () => document.querySelector(".journey-body");
async function toRecordings() {
  goTo("Recordings");
  await screen.findByRole("heading", { name: "Recordings" });
}

describe("a row that its module opens", () => {
  it("brings the viewer with the press, over a map that stays as it was, and closes back onto the row", async () => {
    const { nodeOpen } = await openMap();
    await toRecordings();
    expect(nodeOpen).not.toHaveBeenCalled();
    list().scrollTop = 40;
    fireEvent.scroll(list());
    const at = { path: crumbs(), back: back().title };
    fireEvent.keyDown(pick(2), { key: "Enter" });
    expect(await screen.findByRole("dialog", { name: "Call 2" })).toBeInTheDocument();
    expect(nodeOpen).toHaveBeenCalledExactlyOnceWith("recordings");
    expect(map()).toHaveAttribute("inert");
    // It is no step on the way: Back leads where it led.
    expect({ path: crumbs(), back: back().title }).toEqual(at);
    fireEvent.click(screen.getByRole("button", { name: "Close recordings r2" }));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(map()).not.toHaveAttribute("inert");
    await waitFor(() => expect(pick(2)).toHaveFocus());
    expect(pick(2)).toHaveAttribute("aria-current", "true");
    expect(list().scrollTop).toBe(40);
  });

  it("opens by its arrow too, and gives the focus to the row though the arrow had it", async () => {
    await openMap();
    await toRecordings();
    fireEvent.click(screen.getByRole("button", { name: "Open Call 1" }));
    fireEvent.click(await screen.findByRole("button", { name: "Close recordings r1" }));
    await waitFor(() => expect(pick(1)).toHaveFocus());
  });

  it("says that it did not come, and the next press asks again", async () => {
    const nodeOpen = vi.fn(async () => Viewer);
    nodeOpen.mockRejectedValueOnce(new Error("no such file"));
    vi.spyOn(console, "error").mockImplementation(() => {});
    await openMap({ nodeOpen });
    await toRecordings();
    fireEvent.keyDown(pick(0), { key: "Enter" });
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "keeper could not open “Call 0”. Try again.",
    );
    expect(map()).not.toHaveAttribute("inert");
    fireEvent.keyDown(pick(0), { key: "Enter" });
    expect(await screen.findByRole("dialog", { name: "Call 0" })).toBeInTheDocument();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(nodeOpen).toHaveBeenCalledTimes(2);
  });

  it("does not come once Escape took the press back", async () => {
    let come = (_: typeof Viewer) => {};
    const nodeOpen = () => new Promise<typeof Viewer>((done) => (come = done));
    await openMap({ nodeOpen });
    await toRecordings();
    fireEvent.keyDown(pick(0), { key: "Enter" });
    await settle();
    fireEvent.keyDown(document.activeElement ?? document.body, { key: "Escape" });
    await act(async () => come(Viewer));
    await settle();
    expect(screen.queryByRole("dialog")).toBeNull();
    // The Escape was the press's: they stand where they did.
    expect(screen.getByRole("heading", { name: "Recordings" })).toBeInTheDocument();
  });
});

describe("what no module opens (E03-REQ-18)", () => {
  const press = async () => {
    const row = screen.getByRole("link", { name: /^card\.toml/ });
    fireEvent.keyDown(row, { key: "Enter" });
    fireEvent.keyDown(row, { key: "Enter" });
  };

  it("opens inside keeper by default and in a file's own window on Ctrl+Enter, and no module is asked", async () => {
    const LeafViewer: JourneyShell["LeafViewer"] = ({ onClose }) => (
      <button type="button" onClick={onClose}>
        Close
      </button>
    );
    const { nodeOpen, shell } = await openMap({ LeafViewer }, FILES);
    await press();
    expect(await screen.findByTestId("file-workspace")).toBeInTheDocument();
    expect(shell.openWindow).not.toHaveBeenCalled();
    expect(nodeOpen).not.toHaveBeenCalled();

    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    await waitFor(() => expect(screen.queryByTestId("file-workspace")).toBeNull());
    const row = screen.getByRole("link", { name: /^card\.toml/ });
    fireEvent.keyDown(row, { key: "Enter", ctrlKey: true });
    await waitFor(() => expect(shell.openWindow).toHaveBeenCalledOnce());
    expect(
      vi.mocked(shell.openWindow as NonNullable<JourneyShell["openWindow"]>).mock.calls[0][2],
    ).toBe("file");
    expect(nodeOpen).not.toHaveBeenCalled();
  });

  it("opens in the viewer over the map where there are no such windows", async () => {
    const LeafViewer: JourneyShell["LeafViewer"] = ({ node }) => (
      <div role="dialog" aria-label={node.title} />
    );
    const { nodeOpen, shell } = await openMap(
      { LeafViewer, canOpenFileWindow: () => false },
      FILES,
    );
    await press();
    expect(await screen.findByRole("dialog")).toBeInTheDocument();
    expect(nodeOpen).not.toHaveBeenCalled();
    expect(shell.openWindow).not.toHaveBeenCalled();
  });
});
