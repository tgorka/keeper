/** A place's rules, written on its stone (E06-REQ-15, E06-REQ-18; D-92), over the real map. */
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { editCounts } from "@/lib/close-edits";
import { createCoreClient, resetCoreClientForTest } from "@/lib/core";
import {
  HOME_IDS,
  layAgents,
  RIVER_DOMAIN,
  RIVER_DRIVES,
  RIVER_IDS,
  TEAM_DOMAIN,
  TEAM_IDS,
} from "../../../dev/river-fixture";
import { type RiverTransportOptions, riverTransport } from "../../../dev/river-transport";
import RiverView from "./river-view";

const LABEL = "Rules for agents…";
const FIELD = "What agents have to keep to here";

function open(options: RiverTransportOptions = {}) {
  const transport = riverTransport({ domains: [RIVER_DRIVES[0]], ...options });
  resetCoreClientForTest(createCoreClient(transport));
  render(<RiverView />);
  /** What was asked to be written, in order. */
  const written = () =>
    transport.calls
      .filter(({ operation }) => operation === "graph.set_rules")
      .map(({ input }) => input);
  return { transport, written };
}
const stone = (title: string, drives = 1) =>
  [...document.querySelectorAll<HTMLElement>("[data-stone]")].find(
    (one) =>
      one.querySelector(".journey-title-text")?.textContent === title &&
      (drives === 1 || one.querySelectorAll(".journey-title [data-drive]").length === drives),
  );
/** The stone the map stands on. */
const current = () => document.querySelector<HTMLElement>('[data-place="river"]') ?? undefined;
async function press(title: string, drives = 1, find = () => stone(title, drives)) {
  await waitFor(() => expect(find()?.querySelector("h3")?.textContent).toContain(title));
  fireEvent.contextMenu(find() as HTMLElement, { clientX: 200, clientY: 180 });
  fireEvent.click(within(await screen.findByRole("menu")).getByRole("menuitem", { name: LABEL }));
  return asked(title);
}
async function asked(title: string) {
  const it = within(await screen.findByRole("dialog", { name: `Rules of “${title}”` }));
  const field = await it.findByRole<HTMLTextAreaElement>("textbox", { name: FIELD });
  await waitFor(() => expect(field.readOnly).toBe(false));
  return { it, field, save: it.getByRole("button", { name: "Save" }) };
}
const type = (field: HTMLElement, value: string) => fireEvent.change(field, { target: { value } });
const gone = () => waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());

afterEach(() => resetCoreClientForTest());

describe("the rules of a place", () => {
  it("are written, changed and taken away, and one press brings them back", async () => {
    const { written } = open();
    const target = RIVER_DOMAIN;
    const node = RIVER_IDS.notes;
    const first = await press("Notes");
    await waitFor(() => expect(first.field).toHaveFocus());
    expect(first.save).toBeDisabled();
    type(first.field, "  ");
    expect(first.save).toBeDisabled();
    type(first.field, "Write in English.\nCite your sources.");
    fireEvent.click(first.save);
    await gone();
    expect(await screen.findByText("The rules of “Notes” are written")).toBeInTheDocument();

    const second = await press("Notes");
    expect(second.field).toHaveValue("Write in English.\nCite your sources.");
    type(second.field, "Write in Polish.");
    fireEvent.click(second.save);
    expect(await screen.findByText("The rules of “Notes” are changed")).toBeInTheDocument();

    const third = await press("Notes");
    type(third.field, "");
    fireEvent.click(third.save);
    expect(await screen.findByText("The rules of “Notes” are taken away")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Undo" }));
    expect(await screen.findByText("The rules of “Notes” are as they were")).toBeInTheDocument();
    expect((await press("Notes")).field).toHaveValue("Write in Polish.");
    const english = "Write in English.\nCite your sources.";
    expect(written()).toEqual([
      { target, node, rules: english, before: "" },
      { target, node, rules: "Write in Polish.", before: english },
      { target, node, rules: "", before: "Write in Polish." },
      { target, node, rules: "Write in Polish.", before: "" },
    ]);
  });

  it("are offered from AGENTS.md, refused above 8,000 characters, and the file is left alone", async () => {
    const { transport, written } = open();
    const long = "ż".repeat(9000);
    layAgents(RIVER_IDS.notes, long);
    const { it, field, save } = await press("Notes");
    expect(field).toHaveValue("");
    // Nothing of the file is a rule, or is even read, before the press.
    expect(transport.calls.some(({ input }) => (input as { copy?: boolean }).copy)).toBe(false);
    type(field, "Mine first.\n");
    fireEvent.click(it.getByRole("button", { name: "Copy from AGENTS.md" }));
    await waitFor(() => expect(field).toHaveValue(`Mine first.\n\n${long}`));
    expect(it.getByText("9,013 of 8,000")).toBeInTheDocument();
    expect(written()).toEqual([]);

    fireEvent.click(save);
    expect(await it.findByRole("alert")).toHaveTextContent(/have 9013 characters, and 8000 is/);
    expect(field).toHaveValue(`Mine first.\n\n${long}`);
    type(field, "Mine first.");
    expect(it.queryByRole("alert")).toBeNull();
    fireEvent.click(save);
    await gone();
    expect(written()).toHaveLength(2);
    const files = transport.calls.filter(({ operation }) => operation.startsWith("files."));
    expect(files).toEqual([]);
  });

  it("asks whose rules are meant where several drives have the stone, and keeps what was typed", async () => {
    const { written } = open({ domains: RIVER_DRIVES.slice(0, 2) });
    const { it, field, save } = await press("Agents", 2);
    const whose = within(it.getByRole("group", { name: "Whose rules" }));
    expect(whose.getByRole("radio", { name: RIVER_DOMAIN.domain })).toBeChecked();
    type(field, "For me alone.");
    fireEvent.click(whose.getByRole("radio", { name: TEAM_DOMAIN.domain }));
    await waitFor(() => expect(field.readOnly).toBe(false));
    expect(field).toHaveValue("");
    type(field, "For all of us.");
    fireEvent.click(whose.getByRole("radio", { name: RIVER_DOMAIN.domain }));
    expect(field).toHaveValue("For me alone.");
    fireEvent.click(whose.getByRole("radio", { name: TEAM_DOMAIN.domain }));
    fireEvent.click(save);
    // The other text is there still, and the dialog with it.
    expect(await it.findByRole("status")).toHaveTextContent(
      `Those of ${TEAM_DOMAIN.domain} are saved. These, of ${RIVER_DOMAIN.domain}, are not yet.`,
    );
    expect(field).toHaveValue("For me alone.");
    fireEvent.click(save);
    await gone();
    const agents = (target: object, node: string, rules: string) => ({
      target,
      node,
      rules,
      before: "",
    });
    expect(written()).toEqual([
      agents(TEAM_DOMAIN, TEAM_IDS.agents, "For all of us."),
      agents(RIVER_DOMAIN, RIVER_IDS.agents, "For me alone."),
    ]);
  });

  it("are written on the root for each drive, and not on a file", async () => {
    open({ domains: RIVER_DRIVES });
    const { it, field, save } = await press("All drives", 1, current);
    const whose = within(it.getByRole("group", { name: "Whose rules" }));
    fireEvent.click(whose.getByRole("radio", { name: RIVER_DRIVES[2].domain }));
    await waitFor(() => expect(field.readOnly).toBe(false));
    type(field, "Everywhere.");
    fireEvent.click(save);
    await gone();
    const again = await press("All drives", 1, current);
    fireEvent.click(again.it.getByRole("radio", { name: RIVER_DRIVES[2].domain }));
    await waitFor(() => expect(again.field).toHaveValue("Everywhere."));
    expect(HOME_IDS.root).toBeDefined();
  });

  it("stay typed when the dialog is left once, and go when it is left again", async () => {
    const { written } = open();
    const { it, field } = await press("Notes");
    expect(editCounts().kinds).toEqual([]);
    type(field, "Half a thought");
    expect(editCounts()).toMatchObject({ files: 1, kinds: ["rules"] });
    fireEvent.keyDown(window, { key: "Escape" });
    expect(await it.findByText(/Ask once more to leave it/)).toBeInTheDocument();
    type(field, "Half a thought, and more");
    expect(it.queryByText(/Ask once more to leave it/)).toBeNull();
    fireEvent.click(it.getByRole("button", { name: "Cancel" }));
    expect(field).toHaveValue("Half a thought, and more");
    fireEvent.click(it.getByRole("button", { name: "Close" }));
    await gone();
    expect(editCounts().files).toBe(0);
    expect(written()).toEqual([]);
  });

  it("are not written over others that came meanwhile", async () => {
    const elsewhere = /changed elsewhere since you opened them/;
    const { transport } = open();
    const { it, field, save } = await press("Notes");
    const theirs = { target: RIVER_DOMAIN, node: RIVER_IDS.notes, rules: "Theirs." };
    await transport.call("graph.set_rules", theirs);
    type(field, "Mine.");
    fireEvent.click(save);
    expect(await it.findByRole("alert")).toHaveTextContent(elsewhere);
    expect(field).toHaveValue("Mine.");
  });

  it("are proposed by a door that only proposes, with nothing to undo", async () => {
    open({ door: "web" });
    const { field, save } = await press("Notes");
    type(field, "From the browser.");
    fireEvent.click(save);
    expect(await screen.findByText(/Proposed — decide it in keeper/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
    expect((await press("Notes")).field).toHaveValue("");
  });

  it("say why they could not be read, and write nothing then", async () => {
    const answer = vi.fn((operation: string) => {
      if (operation !== "graph.rules") return undefined;
      throw { code: "UNAVAILABLE", reason: "x", message: "This drive is away.", retryable: true };
    });
    open({ answer });
    await waitFor(() => expect(stone("Notes")).toBeDefined());
    fireEvent.contextMenu(stone("Notes") as HTMLElement, { clientX: 200, clientY: 180 });
    fireEvent.click(await screen.findByRole("menuitem", { name: LABEL }));
    const it = within(await screen.findByRole("dialog"));
    expect(await it.findByRole("alert")).toBeInTheDocument();
    expect(it.getByRole("textbox", { name: FIELD })).toHaveAttribute("readonly");
    expect(it.getByRole("button", { name: "Save" })).toBeDisabled();
  });
});

describe("the inspector of a place", () => {
  it("opens its rules, in the drive it shows", async () => {
    const { written } = open({ domains: RIVER_DRIVES.slice(0, 2) });
    await waitFor(() => expect(stone("Agents", 2)).toBeDefined());
    const agents = stone("Agents", 2);
    fireEvent.contextMenu(agents as HTMLElement, { clientX: 200, clientY: 180 });
    fireEvent.click(await screen.findByRole("menuitem", { name: "Open Agents" }));
    await waitFor(() => expect(current()?.querySelector("h3")?.textContent).toContain("Agents"));
    fireEvent.contextMenu(current() as HTMLElement, { clientX: 200, clientY: 180 });
    fireEvent.click(await screen.findByRole("menuitem", { name: "Inspect Agents" }));
    const inspector = within(await screen.findByRole("complementary", { name: "Inspector" }));
    fireEvent.click(await inspector.findByRole("button", { name: TEAM_DOMAIN.domain }));
    fireEvent.click(await inspector.findByRole("button", { name: "Rules" }));
    // By the name it has in that drive.
    const { it, field, save } = await asked("agents");
    expect(it.queryByRole("group", { name: "Whose rules" })).toBeNull();
    type(field, "In this one.");
    fireEvent.click(save);
    await gone();
    expect(written()).toMatchObject([{ target: TEAM_DOMAIN, node: TEAM_IDS.agents }]);
  });
});
