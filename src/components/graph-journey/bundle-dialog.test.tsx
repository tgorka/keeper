/** A place leaves as an OKF bundle (graph-modules E06 S6, D-96), over the real map. */
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import {
  RIVER_DOMAIN,
  RIVER_DRIVES,
  RIVER_IDS,
  TEAM_DOMAIN,
  TEAM_IDS,
} from "../../../dev/river-fixture";
import { type RiverTransportOptions, riverTransport } from "../../../dev/river-transport";
import RiverView from "./river-view";
import type { JourneyShell } from "./shell-port";

const LABEL = "Export as a bundle…";

function open(pickFolder?: JourneyShell["pickFolder"], options: RiverTransportOptions = {}) {
  const transport = riverTransport({ domains: [RIVER_DRIVES[0]], ...options });
  resetCoreClientForTest(createCoreClient(transport));
  const shell = { openWindow: vi.fn(), LeafViewer: () => null, pickFolder };
  render(<RiverView shell={shell} />);
  /** What was asked to be exported, in order. */
  const asked = () =>
    transport.calls
      .filter(({ operation }) => operation === "graph.export")
      .map(({ input }) => input);
  return { asked, transport };
}
const stone = (title: string, drives = 1) =>
  [...document.querySelectorAll<HTMLElement>("[data-stone]")].find(
    (one) =>
      one.querySelector(".journey-title-text")?.textContent === title &&
      (drives === 1 || one.querySelectorAll(".journey-title [data-drive]").length === drives),
  );
async function menu(title: string, drives = 1) {
  await waitFor(() => expect(stone(title, drives)).toBeDefined());
  fireEvent.contextMenu(stone(title, drives) as HTMLElement, { clientX: 200, clientY: 180 });
  return within(await screen.findByRole("menu"));
}
async function press(title: string, drives = 1) {
  fireEvent.click((await menu(title, drives)).getByRole("menuitem", { name: LABEL }));
  const it = within(await screen.findByRole("dialog", { name: `Export “${title}”` }));
  return {
    it,
    choose: it.getByRole("button", { name: "Choose a folder…" }),
    go: it.getByRole("button", { name: "Export" }),
  };
}

afterEach(() => resetCoreClientForTest());

describe("the export of a place", () => {
  it("writes into the folder the person chose, and says what came of it", async () => {
    const pick = vi.fn(() => Promise.resolve<string | null>("/home/ana/out"));
    const { asked } = open(pick);
    const { it, choose, go } = await press("Notes");
    await waitFor(() => expect(choose).toHaveFocus());
    expect(go).toBeDisabled();
    expect(asked()).toEqual([]);
    fireEvent.click(choose);
    expect(await it.findByText("/home/ana/out")).toBeInTheDocument();
    // Nothing is written by choosing.
    expect(asked()).toEqual([]);
    fireEvent.click(go);
    expect(await it.findByText(/^10 pages and 2 files are in the bundle\./)).toBeInTheDocument();
    const first = {
      target: RIVER_DOMAIN,
      collection: RIVER_IDS.notes,
      folder: "/home/ana/out",
    };
    // Asked again and again until it is over, always for the one that runs.
    expect(asked()).toEqual([first, { ...first, run: "1" }, { ...first, run: "2" }]);
    const left = it.getByRole("region", { name: "Not in it, or not as it was: 2" });
    expect(left).toHaveTextContent("Old tide table Its file was deleted from the drive.");
    expect(it.queryByRole("button", { name: "Export" })).toBeNull();
    fireEvent.click(it.getAllByRole("button", { name: "Close" })[1]);
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("says why a folder will not do, and what stands in one it stopped in", async () => {
    const folders = ["/home/ana/full", null, "/home/ana/stops"];
    const pick = vi.fn(() => Promise.resolve(folders.shift() ?? null));
    const { asked } = open(pick);
    const { it, choose, go } = await press("Notes");
    fireEvent.click(choose);
    await it.findByText("/home/ana/full");
    fireEvent.click(go);
    expect(await it.findByRole("alert")).toHaveTextContent("it holds “notes.txt”");
    // Cancel in the chooser leaves the folder there was.
    fireEvent.click(it.getByRole("button", { name: "Choose another…" }));
    await waitFor(() => expect(pick).toHaveBeenCalledTimes(2));
    expect(it.getByText("/home/ana/full")).toBeInTheDocument();
    fireEvent.click(it.getByRole("button", { name: "Choose another…" }));
    await it.findByText("/home/ana/stops");
    expect(it.queryByRole("alert")).toBeNull();
    fireEvent.click(go);
    expect(await it.findByRole("alert")).toHaveTextContent("8 pages and 0 files stand");
    expect(it.getByRole("region", { name: /^Not in it/ })).toBeInTheDocument();
    expect(asked().length).toBe(4);
  });

  it("asks which drive of a stone of several is meant", async () => {
    const pick = () => Promise.resolve("/home/ana/out");
    const { asked } = open(pick, { domains: RIVER_DRIVES.slice(0, 2) });
    const { it, choose, go } = await press("Agents", 2);
    expect(it.getByRole("radio", { name: RIVER_DOMAIN.domain })).toBeChecked();
    fireEvent.click(it.getByRole("radio", { name: TEAM_DOMAIN.domain }));
    fireEvent.click(choose);
    await it.findByText("/home/ana/out");
    fireEvent.click(go);
    await it.findByText(/are in the bundle/);
    expect(asked()[0]).toEqual({
      target: TEAM_DOMAIN,
      collection: TEAM_IDS.agents,
      folder: "/home/ana/out",
    });
  });

  it("is not offered where there is no folder to choose: on the web and in a node's own window", async () => {
    open();
    const shown = await menu("Notes");
    expect(shown.getByRole("menuitem", { name: "Rules for agents…" })).toBeInTheDocument();
    expect(shown.queryByRole("menuitem", { name: LABEL })).toBeNull();
  });
});
