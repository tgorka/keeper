/** A place leaves as an OKF bundle (graph-modules E06 S6, D-96), over the real map. */
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import {
  holdPrivate,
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
    const of = {
      target: RIVER_DOMAIN,
      collection: RIVER_IDS.notes,
      folder: "/home/ana/out",
      private: false,
    };
    const [look, write] = [
      { ...of, look: true },
      { ...of, look: false },
    ];
    // Looked at first, and nothing here is private. Each is asked again and again until it is over, always
    // for the one that runs.
    expect(asked()).toEqual([
      look,
      { ...look, run: "1" },
      write,
      { ...write, run: "1" },
      { ...write, run: "2" },
    ]);
    expect(it.queryByRole("radio")).toBeNull();
    expect(it.queryByText(/private/)).toBeNull();
    const left = it.getByRole("region", { name: "Not in it, or not as it was: 2" });
    expect(left).toHaveTextContent("Old tide table Its file was deleted from the drive.");
    expect(it.queryByRole("button", { name: "Export" })).toBeNull();
    fireEvent.click(it.getAllByRole("button", { name: "Close" })[1]);
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("asks whether what is private goes along, before anything is written", async () => {
    const pick = () => Promise.resolve("/home/ana/out");
    const { asked } = open(pick);
    holdPrivate(RIVER_IDS.notes, 3);
    const { it, choose, go } = await press("Notes");
    expect(it.queryByRole("radio")).toBeNull();
    fireEvent.click(choose);
    await it.findByText("/home/ana/out");
    fireEvent.click(go);
    // The question says how many there are, and stands at leaving them out.
    const question = await it.findByRole("group", {
      name: "3 of the pages and files here are private.",
    });
    const leave = within(question).getByRole("radio", { name: "Leave out what is private" });
    expect(leave).toBeChecked();
    // It has the focus right after it was drawn, which a busy machine may do in two steps.
    await waitFor(() => expect(leave).toHaveFocus());
    // The second of two quick presses was for the button before the question.
    fireEvent.click(go);
    expect(asked().every((input) => (input as { look: boolean }).look)).toBe(true);
    await new Promise((later) => setTimeout(later, 550));
    fireEvent.click(go);
    expect(await it.findByText(/ 3 private ones were left out\./)).toBeInTheDocument();
    expect(asked().slice(-1)[0]).toMatchObject({ look: false, private: false });
    expect(leave).toBeDisabled();
  });

  it("writes nothing where the dialog is closed while it looks", async () => {
    const { asked } = open(() => Promise.resolve("/home/ana/out"));
    const { it, choose, go } = await press("Notes");
    fireEvent.click(choose);
    await it.findByText("/home/ana/out");
    fireEvent.click(go);
    fireEvent.click(it.getAllByRole("button", { name: "Close" })[1]);
    await new Promise((later) => setTimeout(later, 100));
    expect(asked().length).toBeGreaterThan(0);
    expect(asked().every((input) => (input as { look: boolean }).look)).toBe(true);
  });

  it("takes what is private along when the person says so, and asks anew for another drive", async () => {
    const pick = () => Promise.resolve("/home/ana/out");
    const { asked } = open(pick, { domains: RIVER_DRIVES.slice(0, 2) });
    holdPrivate(RIVER_IDS.agents, 1);
    holdPrivate(TEAM_IDS.agents, 2);
    const { it, choose, go } = await press("Agents", 2);
    fireEvent.click(choose);
    await it.findByText("/home/ana/out");
    fireEvent.click(go);
    await it.findByRole("group", { name: "1 of the pages and files here is private." });
    fireEvent.click(it.getByRole("radio", { name: "Take it along" }));
    fireEvent.click(it.getByRole("radio", { name: TEAM_DOMAIN.domain }));
    expect(it.queryByRole("group", { name: /private/ })).toBeNull();
    await new Promise((later) => setTimeout(later, 550));
    fireEvent.click(go);
    await it.findByRole("group", { name: "2 of the pages and files here are private." });
    expect(it.getByRole("radio", { name: "Leave out what is private" })).toBeChecked();
    fireEvent.click(it.getByRole("radio", { name: "Take it along" }));
    await new Promise((later) => setTimeout(later, 550));
    fireEvent.click(go);
    expect(await it.findByText(/ 2 of them are private\./)).toBeInTheDocument();
    expect(asked().slice(-1)[0]).toMatchObject({ target: TEAM_DOMAIN, look: false, private: true });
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
    // Refused once, looked at in two steps and stopped in the third.
    expect(asked().length).toBe(6);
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
      look: true,
      private: false,
    });
  });

  it("is not offered where there is no folder to choose: on the web and in a node's own window", async () => {
    open();
    const shown = await menu("Notes");
    expect(shown.getByRole("menuitem", { name: "Rules for agents…" })).toBeInTheDocument();
    expect(shown.queryByRole("menuitem", { name: LABEL })).toBeNull();
  });
});
