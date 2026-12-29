/**
 * keeper's bar at an agent's panel (D-125), end to end in the window: the real strip, slot, mirror and
 * renderer over the in-memory store and drive. What Rust does with a state is `keeper-a2ui`'s tests'.
 */
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const shell = vi.hoisted(() => ({
  drive: null as null | import("@/lib/stores/a2ui/memory-drive").MemoryDrive["shell"],
  reported: [] as string[],
}));
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  filesReadonlyRoots: async () => shell.drive?.filesReadonlyRoots() ?? [],
  filesReadonlyGet: async (domain: string, id: string) => shell.drive?.filesReadonlyGet(domain, id),
  filesReadonlyText: async (domain: string, id: string) =>
    shell.drive?.filesReadonlyText(domain, id),
}));
vi.mock("@/lib/crash-report", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/crash-report")>()),
  reportFrontendError: (source: string, error: unknown) => {
    shell.reported.push(`${source} ${error instanceof Error ? error.message : String(error)}`);
  },
}));

import { AgentSlot } from "@/components/graph-journey/agent-slot";
import { PanelStrip } from "@/components/layout/panel-strip";
import { readCookies, writeCookie } from "@/components/ui/cookie-writer";
import { Toaster } from "@/components/ui/sonner";
import { resetCoreClientForTest } from "@/lib/core";
import type { A2uiPanelOrigin } from "@/lib/ipc/gen/A2uiPanelOrigin";
import {
  createMemoryDrive,
  type MemoryDomain,
  type MemoryDrive,
} from "@/lib/stores/a2ui/memory-drive";
import { setPrincipalForTest } from "@/lib/stores/a2ui/memory-graph";
import { forgetFoldersForTest } from "@/lib/stores/a2ui/saved-files";
import { forgetSavesForTest } from "@/lib/stores/a2ui/saves-on-their-way";
import { a2uiApp, resetA2uiAppForTest, startA2uiSurfaces } from "@/lib/stores/a2ui-app";
import {
  createMemoryA2uiTransport,
  type MemoryA2uiTransport,
} from "@/lib/stores/a2ui-memory-transport";
import { JOURNEY_FINDER_AGENT_SLOT } from "@/lib/stores/a2ui-slots";
import { A2UI_CATALOG_ID } from "@/lib/stores/a2ui-transport";
import { panelsStore, resetPanelsStoreForTest } from "@/lib/stores/panels";
import {
  BIRDS_COMPONENTS,
  BIRDS_ID,
  BIRDS_TITLE,
  birds,
  HARBOR as FIXTURE_HARBOR,
  MARSH as FIXTURE_MARSH,
} from "../../../../dev/a2ui-saved-fixture";
import { saveStateCommand } from "./commands";
import { UNHEARD_SENTENCE } from "./panel-bar";

const HARBOR: MemoryDomain = { ...FIXTURE_HARBOR, hasGraph: false };
const MARSH: MemoryDomain = { ...FIXTURE_MARSH, hasGraph: false };

const NOTE = "Two egrets flew back over the reeds.";

let store: MemoryA2uiTransport;
let drive: MemoryDrive;

const draw = (state = birds(2, 1, 8), slot?: string) =>
  store.agent.upsert(BIRDS_ID, {
    title: BIRDS_TITLE,
    components: BIRDS_COMPONENTS,
    state,
    ...(slot && { slot }),
  });

function drives(...domains: MemoryDomain[]) {
  drive = createMemoryDrive(domains);
  shell.drive = drive.shell;
  resetCoreClientForTest(drive.client);
}

/** The strip with the agent's panel in it, its drawing up. */
async function strip() {
  draw();
  resetA2uiAppForTest(store.transport);
  startA2uiSurfaces();
  panelsStore.getState().presentPanel({ kind: "a2ui", surfaceId: BIRDS_ID });
  render(
    <>
      <PanelStrip />
      <Toaster />
    </>,
  );
  await screen.findByText("North hide");
  await screen.findByRole("button", { name: /^Saved states \d/ });
}

async function slotted() {
  draw(undefined, JOURNEY_FINDER_AGENT_SLOT);
  resetA2uiAppForTest(store.transport);
  startA2uiSurfaces();
  render(
    <>
      <AgentSlot slot={JOURNEY_FINDER_AGENT_SLOT} resolver={{ resolve: async () => null }} />
      <Toaster />
    </>,
  );
  await screen.findByText("North hide");
  await screen.findByRole("button", { name: /^Saved states \d/ });
}

const press = async (name: string | RegExp, within_: HTMLElement = document.body) => {
  const button = await within(within_).findByRole("button", { name });
  await act(async () => fireEvent.click(button));
};
const listed = () => [...document.querySelectorAll<HTMLElement>("[data-saved-row]")];
const row = async (name: string) =>
  waitFor(() => {
    const found = listed().find((one) => one.textContent?.startsWith(name));
    if (found === undefined) throw new Error(`no row ${name}`);
    return found;
  });
const openRow = async (name: string) => {
  const found = await row(name);
  await act(async () => fireEvent.click(found));
};
const form = async () =>
  screen.findByRole("form", { name: "Where should keeper save this state?" });
const called = (operation: string) =>
  store.calls.filter((call) => call.operation === operation).map((call) => call.input);
const state = (id = BIRDS_ID) => store.agent.peek(id)?.state;
const saveNamed = async (name: string) => {
  await press("Save state");
  const asked = await form();
  fireEvent.change(within(asked).getByLabelText("State name"), { target: { value: name } });
  await press("Save state", asked);
};

beforeEach(() => {
  setPrincipalForTest("ann");
  resetPanelsStoreForTest();
  forgetFoldersForTest();
  forgetSavesForTest();
  writeCookie("keeper_a2ui_save_place=; path=/; max-age=0");
  shell.reported.length = 0;
  store = createMemoryA2uiTransport();
  drives(HARBOR, MARSH);
});

afterEach(async () => {
  // Taken down before the stores are emptied: a panel that still stands is drawn once more by
  // that, outside of `act`, and React's last task may come when the window is gone already.
  cleanup();
  setPrincipalForTest(null);
  resetA2uiAppForTest();
  resetCoreClientForTest();
  await new Promise((done) => setTimeout(done));
});

describe("saving where no drive takes a panel", () => {
  it.each([
    [
      "an older server",
      { ...HARBOR, saidOutside: undefined },
      "current",
      /server has to be updated/,
    ],
    ["no connection", HARBOR, "offline", /^Your drives cannot be reached right now\./],
  ] as const)("with %s keeps the state here, says why and writes nothing", async (_, domain, as, why) => {
    drives(domain);
    drive.setState(as);
    await strip();
    await press("Save state");
    const said = await screen.findByText(why);
    expect(said).toHaveTextContent("Kept on this device for up to 30 days.");
    expect(await row("Saved by you")).toHaveFocus();
    expect(called("a2ui.state_keep")).toEqual([{ surface_id: BIRDS_ID }]);
    expect(called("a2ui.state_export")).toEqual([]);
    const asked = drive.calls.map(({ operation }) => operation);
    expect(asked.filter((one) => /put|mkdir/.test(one))).toEqual([]);
    expect(state()).toEqual(birds(2, 1, 8));
  });

  it("puts what is typed by with it", async () => {
    drives();
    drive.setState("notConnected");
    await strip();
    fireEvent.change(screen.getByLabelText("Field note"), { target: { value: NOTE } });
    await press("Save state");
    expect(await row("Saved by you")).toHaveTextContent("With what you typed");
    expect(store.peekTyped(BIRDS_ID)).toEqual({ "/draft/note": NOTE });
  });
});

describe("the question before a save to a drive", () => {
  it("proposes the own drive, says who reads it, and saves nothing before the press", async () => {
    await strip();
    fireEvent.change(screen.getByLabelText("Field note"), { target: { value: NOTE } });
    await press("Save state");
    const asked = await form();
    const place = within(asked).getByLabelText<HTMLSelectElement>("Place");
    expect(place).toHaveFocus();
    expect(place.selectedOptions[0]).toHaveTextContent("Harbor");
    expect(place).toHaveAccessibleDescription(/Only you, and agents with access to Harbor/);
    expect(within(asked).getByLabelText("Include what I typed")).not.toBeChecked();
    expect(within(asked).getByLabelText("Keep from agents")).not.toBeChecked();
    // The drawing stands there and nothing in it can be used meanwhile.
    expect(document.querySelector("[data-a2ui-drawing]")).toHaveAttribute("inert");
    expect(Object.keys(drive.states("harbor"))).toEqual([]);
    // The store has what is typed by now: only the box may put it into the file.
    await act(async () => a2uiApp().flushTyped(BIRDS_ID));
    expect(store.peekTyped(BIRDS_ID)).toEqual({ "/draft/note": NOTE });

    fireEvent.change(within(asked).getByLabelText("State name"), {
      target: { value: "At sunrise" },
    });
    await press("Save state", asked);
    expect(await screen.findByText("“At sunrise” is saved on Harbor.")).toBeInTheDocument();
    expect(await row("At sunrise")).toHaveFocus();
    const [[path, text] = ["", ""]] = Object.entries(drive.states("harbor"));
    expect(path).toMatch(/^files\/panels\/Dawn-bird-count\/\d{4}-.*-At-sunrise\.panel\.json$/);
    expect(JSON.parse(text)).toMatchObject({ state: birds(2, 1, 8), title: BIRDS_TITLE });
    expect(text).not.toContain(NOTE);
    // Nothing typed is asked for; the conversation's id is, for nobody else reads this drive.
    expect(called("a2ui.state_export")).toEqual([
      { surface_id: BIRDS_ID, include_conversation_id: true },
    ]);
    expect(JSON.parse(text)).not.toHaveProperty("tags");
    expect(screen.getByRole("button", { name: /^Saved states 1/ })).toBeInTheDocument();
  });

  it("puts what was typed into the file, and the mark that keeps agents out, only where ticked", async () => {
    await strip();
    fireEvent.change(screen.getByLabelText("Field note"), { target: { value: NOTE } });
    await press("Save state");
    const asked = await form();
    fireEvent.click(within(asked).getByLabelText("Include what I typed"));
    fireEvent.click(within(asked).getByLabelText("Keep from agents"));
    await press("Save state", asked);
    await screen.findByText(/is saved on Harbor/);
    const [text = ""] = Object.values(drive.states("harbor"));
    expect(JSON.parse(text)).toMatchObject({ tags: ["private"], typed: { "/draft/note": NOTE } });
    // Off again at the next one.
    await press("Save state");
    const again = await form();
    expect(within(again).getByLabelText("Include what I typed")).not.toBeChecked();
    expect(within(again).getByLabelText("Keep from agents")).not.toBeChecked();
  });

  it("names the places it looked at where there is no saved state of this panel", async () => {
    await strip();
    await press(/^Saved states/);
    expect(
      await screen.findByText(
        "keeper sees no saved states of this panel on this device or on Harbor. Save a state to come back to it.",
      ),
    ).toBeVisible();
  });

  it("offers nothing typed where nothing is", async () => {
    await strip();
    await press("Save state");
    expect(within(await form()).queryByLabelText("Include what I typed")).toBeNull();
  });

  it("asks once where it goes, and again when its readers change", async () => {
    drives(MARSH);
    await strip();
    await press("Save state");
    const asked = await form();
    const place = within(asked).getByLabelText<HTMLSelectElement>("Place");
    // A drive others read is never proposed.
    expect(place.value).toBe("");
    expect(within(asked).getByRole("button", { name: "Save state" })).toBeDisabled();
    const marsh = within(asked).getByRole<HTMLOptionElement>("option", { name: "Marsh watch" });
    fireEvent.change(place, { target: { value: marsh.value } });
    expect(place).toHaveAccessibleDescription(/People: you, Teal, Sedge, Rail and 2 more/);
    await press("Save state", asked);
    await screen.findByText(/is saved on Marsh watch/);

    await press("Save state");
    const kept = await form();
    expect(within(kept).getByLabelText<HTMLSelectElement>("Place").value).toBe(marsh.value);
    expect(within(kept).getByText("files/panels/Dawn-bird-count")).toBeInTheDocument();
    await press("Cancel", kept);
    expect(screen.getByRole("button", { name: "Save state" })).toBeEnabled();

    drive.setDomains([{ ...MARSH, readers: [...(MARSH.readers ?? []), "Bittern"] }]);
    await press("Save state");
    const changed = await form();
    expect(
      within(changed).getByText(/Who reads the drive chosen last on this device has changed/),
    ).toBeInTheDocument();
    expect(within(changed).getByLabelText<HTMLSelectElement>("Place").value).toBe("");
  });

  it("finds a panel's folder on a drive it was not looked for in yet", async () => {
    await strip();
    await saveNamed("At sunrise");
    await screen.findByText(/is saved on Harbor/);
    const [text = ""] = Object.values(drive.states("harbor"));
    drive.write(MARSH.name, "files/panels/Birds-of-May/2026-05-02-0640-First.panel.json", text);
    await press("Save state");
    const asked = await form();
    const place = within(asked).getByLabelText<HTMLSelectElement>("Place");
    const marsh = within(asked).getByRole<HTMLOptionElement>("option", { name: "Marsh watch" });
    await act(async () => fireEvent.change(place, { target: { value: marsh.value } }));
    expect(await within(asked).findByText("files/panels/Birds-of-May")).toBeInTheDocument();
    expect(within(asked).queryByLabelText("Folder of this panel")).toBeNull();
  });
});

describe("what the drive is at the press", () => {
  /** The form over Marsh watch, its readers shown and the drive chosen. */
  const chosen = async () => {
    await strip();
    await press("Save state");
    const asked = await form();
    const place = within(asked).getByLabelText<HTMLSelectElement>("Place");
    const marsh = within(asked).getByRole<HTMLOptionElement>("option", { name: "Marsh watch" });
    await act(async () => fireEvent.change(place, { target: { value: marsh.value } }));
    return asked;
  };
  const written = () => drive.calls.filter(({ operation }) => /put|mkdir/.test(operation));

  it.each<[string, () => void, RegExp, string[]]>([
    [
      "has other readers",
      () => drive.setDomains([HARBOR, { ...MARSH, readers: ["Heron", "Bittern"] }]),
      /^Who reads Marsh watch has changed meanwhile\. This state was not saved\./,
      ["Harbor", "Marsh watch", "This device only"],
    ],
    [
      "is gone",
      () => drive.setDomains([HARBOR]),
      /^Nothing can be saved to Marsh watch right now\. This state was not saved\./,
      ["Harbor", "This device only"],
    ],
    [
      "has a server that takes it back",
      () => drive.setDomains([HARBOR, { ...MARSH, saidOutside: undefined }]),
      /^Nothing can be saved to Marsh watch right now\. This state was not saved\./,
      ["Harbor", "This device only"],
    ],
    [
      "is not reached, nor any other",
      () => drive.setState("offline"),
      /^Your drives cannot be reached right now\. This state was not saved\./,
      ["Harbor", "Marsh watch", "This device only"],
    ],
  ])("writes nothing where it %s, says so and asks again", async (_, change, why, places) => {
    const asked = await chosen();
    change();
    await press("Save state", asked);
    expect(await within(asked).findByRole("alert")).toHaveTextContent(why);
    const place = within(asked).getByLabelText<HTMLSelectElement>("Place");
    expect(place.value).toBe("");
    expect(place).toHaveFocus();
    const offered = [...place.options].filter(({ disabled }) => !disabled);
    expect(offered.map(({ text }) => text)).toEqual(places);
    expect(within(asked).getByRole("button", { name: "Save state" })).toBeDisabled();
    expect(written()).toEqual([]);
    expect(drive.states(MARSH.name)).toEqual({});
  });

  it("goes on once the person chose again among those it has now", async () => {
    const asked = await chosen();
    drive.setDomains([HARBOR, { ...MARSH, readers: ["Heron", "Bittern"] }]);
    await press("Save state", asked);
    const place = within(asked).getByLabelText<HTMLSelectElement>("Place");
    await waitFor(() => expect(place.value).toBe(""));
    const marsh = within(asked).getByRole<HTMLOptionElement>("option", { name: "Marsh watch" });
    await act(async () => fireEvent.change(place, { target: { value: marsh.value } }));
    expect(place).toHaveAccessibleDescription(/People: you, Bittern\./);
    await press("Save state", asked);
    expect(await screen.findByText(/is saved on Marsh watch\./)).toBeInTheDocument();
  });
});

describe("what the file says of who drew the panel", () => {
  /** As T3 names the conversation of a delegated task: with words of the task. */
  const DELEGATED = "thread:delegated-task:command%3Amcp%3A0b7c2f4e%3Aletter-about-the-marsh";
  const T3 = { told_by: "t3", t3_environment: "environment-1", t3_thread: DELEGATED } as const;
  const BY_ID = /names the T3 conversation by its id\./;
  const BY_NAME = /The file also says which agent drew this panel\./;
  const drawnBy = async (origin?: A2uiPanelOrigin) => {
    store.agent.upsert(BIRDS_ID, { components: BIRDS_COMPONENTS, state: birds(2, 1, 8), origin });
    await strip();
    await press("Save state");
    const asked = await form();
    return { asked, place: within(asked).getByLabelText<HTMLSelectElement>("Place") };
  };
  const choose = async (asked: HTMLElement, name: string) => {
    const option = within(asked).getByRole<HTMLOptionElement>("option", { name });
    const place = within(asked).getByLabelText<HTMLSelectElement>("Place");
    await act(async () => fireEvent.change(place, { target: { value: option.value } }));
  };
  const written = async (domain: MemoryDomain) => {
    await screen.findByText(new RegExp(`is saved on ${domain.displayName}\\.`));
    const [text = ""] = Object.values(drive.states(domain.name));
    return { text, origin: (JSON.parse(text) as { origin?: unknown }).origin };
  };
  const NO_ID = /letter-about|t3_|"t3"|environment/;

  it("names the conversation by its id on the person's own drive, and the form says so", async () => {
    const { asked, place } = await drawnBy({ ...T3, agent: "Sedge" });
    expect(place).toHaveAccessibleDescription(BY_ID);
    await press("Save state", asked);
    const { text, origin } = await written(HARBOR);
    // Which T3 keeper is connected to is in no file.
    expect(origin).toEqual({ told_by: "t3", agent: "Sedge", t3_thread: DELEGATED });
    expect(text).not.toContain("environment");
  });

  it("names the agent alone on a drive others read, and a copy of it says the same", async () => {
    const { asked, place } = await drawnBy({ ...T3, agent: "Sedge" });
    await choose(asked, "Marsh watch");
    expect(place).toHaveAccessibleDescription(BY_NAME);
    expect(place).not.toHaveAccessibleDescription(BY_ID);
    await press("Save state", asked);
    const { text, origin } = await written(MARSH);
    expect(text).not.toMatch(NO_ID);
    expect(origin).toEqual({ told_by: "agent", agent: "Sedge" });

    await openRow("Saved at");
    // It says so before anything is restored: on the state that is read, not at the panel.
    const read = await waitFor(() => {
      const found = document.querySelector("[data-saved-state] [data-panel-origin]");
      if (found === null) throw new Error("not open");
      return found;
    });
    expect(read).toHaveTextContent("The saved state says it is by “Sedge”");
    await press("Restore here");
    const line = () => document.querySelector("[data-panel-origin]")?.textContent;
    await waitFor(() => expect(line()).toBe("The saved state says it is by “Sedge”"));
  });

  it("says nothing where the file has nothing of it", async () => {
    const { asked, place } = await drawnBy(T3);
    expect(place).toHaveAccessibleDescription(BY_ID);
    await choose(asked, "This device only");
    expect(place).not.toHaveAccessibleDescription(/The file also says/);
    await choose(asked, "Marsh watch");
    expect(place).not.toHaveAccessibleDescription(/The file also says/);
    await press("Save state", asked);
    const { text, origin } = await written(MARSH);
    expect(text).not.toMatch(NO_ID);
    expect(origin).toBeUndefined();
  });

  it("says nothing of a panel nobody told of", async () => {
    const { place } = await drawnBy();
    expect(place).toHaveAccessibleDescription(/Only you, and agents with access to Harbor/);
    expect(place).not.toHaveAccessibleDescription(/The file also says/);
  });

  it("writes no id where somebody else reads the drive by the time of the press", async () => {
    const { asked, place } = await drawnBy({ ...T3, agent: "Sedge" });
    expect(place).toHaveAccessibleDescription(BY_ID);
    drive.setDomains([{ ...HARBOR, readers: ["Wren", "Teal"] }, MARSH]);
    await press("Save state", asked);
    expect(await within(asked).findByRole("alert")).toHaveTextContent(
      /^Who reads Harbor has changed meanwhile\. This state was not saved\./,
    );
    expect(drive.states(HARBOR.name)).toEqual({});
    await choose(asked, "Harbor");
    expect(place).toHaveAccessibleDescription(BY_NAME);
    expect(place).not.toHaveAccessibleDescription(BY_ID);
    await press("Save state", asked);
    expect((await written(HARBOR)).text).not.toMatch(NO_ID);
  });
});

describe("a drive that became a group's, with nobody else in it yet", () => {
  const SHARED: MemoryDomain = { ...HARBOR, kind: "group" };

  it("is told as that at the press, and not as other readers", async () => {
    await strip();
    await press("Save state");
    const asked = await form();
    drive.setDomains([SHARED, MARSH]);
    await press("Save state", asked);
    expect(await within(asked).findByRole("alert")).toHaveTextContent(
      "Harbor is no longer your own drive. This state was not saved. Choose again where it goes.",
    );
    expect(within(asked).getByLabelText<HTMLSelectElement>("Place").value).toBe("");
    expect(drive.states(HARBOR.name)).toEqual({});
  });

  it("gets nothing sent again that was made for the person's own", async () => {
    await strip();
    drive.nextPut("silent");
    await saveNamed("At sunrise");
    await screen.findByRole("alert");
    drive.setSilent(false);
    drive.setDomains([SHARED, MARSH]);
    const puts = () => drive.sent();
    const before = puts();
    await press("Send again");
    expect(
      await screen.findByText("Harbor is no longer your own drive, so keeper sent nothing there."),
    ).toBeVisible();
    expect(puts()).toBe(before);
  });
});

describe("a save that does not end well", () => {
  const UNKNOWN = /keeper does not know whether “At sunrise” reached Harbor\./;
  const files = () => Object.keys(drive.states("harbor"));

  it("is told as saved where the answer alone was lost", async () => {
    await strip();
    drive.nextPut("lost");
    await saveNamed("At sunrise");
    expect(await screen.findByText("“At sunrise” is saved on Harbor.")).toBeInTheDocument();
    expect(await row("At sunrise")).toHaveFocus();
    expect(files()).toHaveLength(1);
  });

  it("is on its way where it failed after it was queued, and arrives once", async () => {
    await strip();
    drive.nextPut("failed");
    await saveNamed("At sunrise");
    expect(await screen.findByText("“At sunrise” is on its way to Harbor.")).toBeInTheDocument();
    expect(drive.waiting()).toHaveLength(1);
    const waits = () =>
      screen.queryByText((_, one) => {
        return (
          one?.tagName === "P" && one.textContent === "At sunrise has not arrived on Harbor yet."
        );
      });
    expect(waits()).toBeInTheDocument();
    expect(screen.queryByText(/keeper sees no saved states/)).toBeNull();
    drive.flush();
    expect(files()).toHaveLength(1);
    await press(/^Saved states/);
    await press(/^Saved states/);
    expect(await row("At sunrise")).toBeInTheDocument();
    expect(waits()).toBeNull();
  });

  it("waits here where the drive was not reached after the question", async () => {
    await strip();
    await saveNamed("First sweep");
    await row("First sweep");
    await press("Save state");
    const asked = await form();
    // The folder is there, so nothing but the put asks the server.
    drive.setOffline(true);
    await press("Save state", asked);
    expect(
      await screen.findByText(
        /^“Saved at .*” waits on this device and goes to Harbor by itself\.$/,
      ),
    ).toBeInTheDocument();
  });

  it.each([
    ["files.not_editor", "You may not write to this drive."],
    ["files.too_large", "This state is too large for the drive."],
  ] as const)("is told as not saved, and why, where the server refuses it: %s", async (refuses, why) => {
    await strip();
    await saveNamed("First sweep");
    await row("First sweep");
    // The panel has its folder there; the right to write was taken since, and nothing here says so.
    drive.setDomains([{ ...HARBOR, refuses }, MARSH]);
    await saveNamed("At sunrise");
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(`This state was not saved. ${why}`);
    expect(within(await form()).getByLabelText("State name")).toHaveValue("At sunrise");
    expect(document.body).not.toHaveTextContent(/does not know|may still arrive|on its way/);
    expect([files().length, drive.waiting()]).toEqual([1, []]);
    // It is over: the next question is a new one.
    await press("Cancel");
    await press("Save state");
    expect(within(await form()).queryByText(/At sunrise/)).toBeNull();
  });

  it("says why where the server refused it and it stays in the queue", async () => {
    await strip();
    drive.nextPut("refused");
    await saveNamed("At sunrise");
    expect(
      await screen.findByText(
        "“At sunrise” waits on this device, for Harbor did not take it. You may not write to this drive.",
      ),
    ).toBeInTheDocument();
    expect(drive.waiting()).toHaveLength(1);
  });

  const puts = () => drive.sent();

  it("is told as not known where nobody says; the next Save state looks, and a press sends", async () => {
    await strip();
    drive.nextPut("silent");
    await saveNamed("At sunrise");
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(UNKNOWN);
    expect(alert).toHaveTextContent("The file may still arrive there.");
    expect(document.body).not.toHaveTextContent(/not saved|cannot be reached/i);

    await press("Send again");
    expect(await screen.findByRole("alert")).toHaveTextContent(UNKNOWN);
    await press("Save state");

    // Closed and opened again it is asked about: nothing is sent, and no new question stands there.
    const before = puts();
    await press("Save state");
    expect(await screen.findByRole("alert")).toHaveTextContent(UNKNOWN);
    expect(screen.queryByRole("form")).toBeNull();
    expect(puts()).toBe(before);
    await press("Save state");
    drive.setSilent(false);
    drive.flush();
    await press("Save state");
    expect(await screen.findByText("“At sunrise” is saved on Harbor.")).toBeInTheDocument();
    expect(puts()).toBe(before);
    expect(files()).toHaveLength(1);
    // It is over: the next one is a new question.
    await press("Save state");
    expect(await form()).toBeInTheDocument();
  });

  it("lets it be by itself where the person kept a state on this device since", async () => {
    await strip();
    drive.nextPut("silent");
    await saveNamed("At sunrise");
    await screen.findByRole("alert");
    await press("Keep on this device");
    expect(
      await screen.findByText(
        "Kept on this device for up to 30 days. “At sunrise” may still arrive on Harbor.",
      ),
    ).toBeInTheDocument();
    expect(await row("Saved by you")).toHaveFocus();
    drive.setSilent(false);
    const before = puts();

    await press("Save state");
    expect(await screen.findByRole("alert")).toHaveTextContent(UNKNOWN);
    expect(
      screen.getByText("You kept a state of this panel on this device since."),
    ).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Send again" })).toBeEnabled();
    await press("Let it be");
    const asked = await form();
    expect(within(asked).getByText("“At sunrise” may still arrive on Harbor.")).toBeVisible();
    expect(puts()).toBe(before);
    await press("Cancel", asked);
    // Nobody asks about it any more.
    await press("Save state");
    expect(within(await form()).queryByText(/At sunrise/)).toBeNull();
    expect(puts()).toBe(before);
  });

  it("tells of the earlier one in the new question where it arrived meanwhile", async () => {
    await strip();
    drive.nextPut("silent");
    await saveNamed("At sunrise");
    await screen.findByRole("alert");
    await press("Keep on this device");
    await row("Saved by you");
    drive.setSilent(false);
    drive.flush();
    await press("Save state");
    expect(within(await form()).getByText("“At sunrise” is saved on Harbor.")).toBeVisible();
  });

  it("stays the one asked about where the person began another and saved nothing", async () => {
    await strip();
    drive.nextPut("silent");
    await saveNamed("At sunrise");
    await screen.findByRole("alert");
    drive.setSilent(false);
    await press("Save another");
    const asked = await form();
    expect(within(asked).getByText("“At sunrise” may still arrive on Harbor.")).toBeVisible();
    await press("Cancel", asked);
    await press("Save state");
    expect(await screen.findByRole("alert")).toHaveTextContent(UNKNOWN);
    await press("Send again");
    expect(await screen.findByText("“At sunrise” is on its way to Harbor.")).toBeInTheDocument();
    expect(drive.waiting()).toHaveLength(1);
  });

  it("is told as not saved where the drive refuses it at the second sending", async () => {
    await strip();
    drive.nextPut("silent");
    await saveNamed("At sunrise");
    await screen.findByRole("alert");
    drive.setSilent(false);
    // It never got into the queue, and nobody could say so.
    drive.emptyQueue();
    drive.setDomains([{ ...HARBOR, refuses: "files.not_editor" }, MARSH]);
    await press("Send again");
    expect(
      within(await form()).getByText(
        "“At sunrise” was not saved. You may not write to this drive.",
      ),
    ).toBeVisible();
  });

  it("says that its name is taken where another file has it, and offers another save", async () => {
    await strip();
    drive.nextPut("silent");
    await saveNamed("At sunrise");
    await screen.findByRole("alert");
    drive.setSilent(false);
    const [path = ""] = drive.waiting();
    drive.write("harbor", path, "somebody else's");
    const before = puts();
    await press("Send again");
    expect(
      await screen.findByText(
        /^Another file has this name on Harbor, so it cannot be sent again\./,
      ),
    ).toHaveTextContent("Save another instead.");
    expect(screen.getByRole("alert")).toHaveTextContent(UNKNOWN);
    expect(screen.queryByText(/It is sent under the same name/)).toBeNull();
    expect(screen.queryByRole("button", { name: "Send again" })).toBeNull();
    expect(puts()).toBe(before);
    await press("Save another");
    expect(await form()).toBeInTheDocument();
  });

  it("only looks for it where its readers changed since", async () => {
    await strip();
    drive.nextPut("silent");
    await saveNamed("At sunrise");
    await screen.findByRole("alert");
    drive.setSilent(false);
    drive.setDomains([{ ...HARBOR, readers: ["Heron", "Bittern"] }, MARSH]);
    const before = puts();
    await press("Send again");
    expect(
      await screen.findByText("Who reads Harbor has changed since, so keeper sent nothing there."),
    ).toBeVisible();
    expect(screen.getByRole("alert")).toHaveTextContent(UNKNOWN);
    expect(puts()).toBe(before);
  });

  it("is told over the window where the form was closed, or the panel dismissed, meanwhile", async () => {
    await strip();
    drive.nextPut("failed");
    await press("Save state");
    const asked = await form();
    fireEvent.change(within(asked).getByLabelText("State name"), {
      target: { value: "At sunrise" },
    });
    fireEvent.click(within(asked).getByRole("button", { name: "Save state" }));
    fireEvent.keyDown(asked, { key: "Escape" });
    expect(screen.queryByRole("form")).toBeNull();
    await press("Dismiss surface");
    expect(await screen.findByText("“At sunrise” is on its way to Harbor.")).toBeInTheDocument();
    expect(state()).toBeUndefined();
  });

  it("keeps the form where nothing was sent, and offers this device", async () => {
    await strip();
    await press("Save state");
    const asked = await form();
    fireEvent.change(within(asked).getByLabelText("State name"), {
      target: { value: "At sunrise" },
    });
    // A new folder cannot be made without the server.
    drive.setOffline(true);
    await press("Save state", asked);
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "This state was not saved. The drive cannot be reached right now.",
    );
    expect(within(await form()).getByLabelText("State name")).toHaveValue("At sunrise");
    await press("Keep on this device");
    expect(await screen.findByText("Kept on this device for up to 30 days.")).toBeInTheDocument();
    expect(await row("Saved by you")).toBeInTheDocument();
    expect([files(), drive.waiting()]).toEqual([[], []]);
  });
});

describe("what makes room for what", () => {
  const saveHere = async () => {
    await act(async () => {
      await store.transport.call("a2ui.state_keep", { surface_id: BIRDS_ID });
    });
  };
  const whys = () => store.saved.kept().map(({ why }) => why);

  it("nothing an agent draws takes what the person saved, typed or not", async () => {
    await strip();
    await saveHere();
    fireEvent.change(screen.getByLabelText("Field note"), { target: { value: NOTE } });
    await act(async () => a2uiApp().flushTyped(BIRDS_ID));
    const { panel_id = "" } = await store.transport.call("a2ui.kept_list", {
      surface_id: BIRDS_ID,
    });
    // One an hour, as the store keeps them, for as long as nobody looks.
    for (let hour = 1; hour <= 12; hour += 1) {
      const surface = {
        panelId: panel_id ?? "",
        revision: hour,
        catalogId: A2UI_CATALOG_ID,
        components: BIRDS_COMPONENTS,
        state: birds(hour, 1, 8),
        restored: false,
        unheard: false,
        origins: {},
      };
      store.saved.keep(BIRDS_ID, surface, "replaced");
    }
    expect(whys()).toEqual([...Array(10).fill("replaced"), "saved"]);
    await press(/^Saved states/);
    expect(await row("Saved by you")).toBeInTheDocument();
  });

  it("Save state says that the person's own oldest went for the eleventh", async () => {
    drives();
    drive.setState("notConnected");
    await strip();
    for (let count = 0; count < 10; count += 1) await saveHere();
    await press("Save state");
    expect(
      await screen.findByText(/A state you saved here earlier is no longer kept\.$/),
    ).toBeVisible();
    expect(whys()).toEqual(Array(10).fill("saved"));
  });

  it("a dismissal leaves its state beside ten saved ones, and takes none of them", async () => {
    await strip();
    for (let count = 0; count < 10; count += 1) await saveHere();
    await press(/^Saved states/);
    await screen.findByRole("button", { name: /^Saved states 10/ });
    await press("Dismiss surface");
    expect(await screen.findByText("Kept on this device for up to 30 days")).toBeInTheDocument();
    expect(screen.queryByText(/no longer kept/)).toBeNull();
    expect(whys()).toEqual(["dismissed", ...Array(10).fill("saved")]);
    await press("Undo");
    await screen.findByText("North hide");
  });

  it("a dismissal of which nothing is left says so, and offers no Undo", async () => {
    await strip();
    store.saved.forgetNext();
    await press("Dismiss surface");
    expect(
      await screen.findByText("The panel is gone, and keeper has no last state of it."),
    ).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
  });

  it("nothing is replaced here where the present state was not kept", async () => {
    await strip();
    await saveHere();
    await press(/^Saved states/);
    await openRow("Saved by you");
    await screen.findByRole("button", { name: "Restore here" });
    act(() => store.agent.patch(BIRDS_ID, [{ path: "/state/birds/0/count", value: "7" }]));
    store.saved.forgetNext();
    await press("Restore here");
    expect(await screen.findByText("keeper could not restore it.")).toBeVisible();
    expect(state()).toEqual(birds(7, 1, 8));
  });
});

describe("the list and a state opened to read", () => {
  const begin = async () => {
    await strip();
    await saveNamed("At sunrise");
    await row("At sunrise");
    act(() => store.agent.patch(BIRDS_ID, [{ path: "/state/birds/0/count", value: "7" }]));
  };

  it("moves by the arrow keys, opens with the focus on the way back, and unwinds by Escape", async () => {
    await begin();
    await act(async () => {
      await store.transport.call("a2ui.state_keep", { surface_id: BIRDS_ID });
    });
    await press(/^Saved states/);
    await press(/^Saved states/);
    const [file, kept] = [await row("At sunrise"), await row("Saved by you")];
    await waitFor(() => expect(file).toHaveFocus());
    expect([file.tabIndex, kept.tabIndex]).toEqual([0, -1]);
    fireEvent.keyDown(file, { key: "ArrowDown" });
    expect(kept).toHaveFocus();
    fireEvent.keyDown(kept, { key: "Home" });
    expect(file).toHaveFocus();
    fireEvent.keyDown(file, { key: "End" });
    await openRow("Saved by you");
    const back = await screen.findByRole("button", { name: "Saved states" });
    expect(back).toHaveFocus();
    expect(back).toHaveAccessibleDescription(/Saved by you.*Read only.*Kept on this device/s);
    fireEvent.keyDown(back, { key: "Escape" });
    await waitFor(() => expect(kept).toHaveFocus());
    fireEvent.keyDown(kept, { key: "Escape" });
    await waitFor(() =>
      expect(screen.getByRole("button", { name: /^Saved states 2/ })).toHaveFocus(),
    );
    expect(document.querySelector("[data-saved-row]")).toBeNull();
  });

  it("shows the drawing without a control and what differs, and leaves the panel as it is", async () => {
    await begin();
    const before = store.agent.peek(BIRDS_ID);
    await openRow("At sunrise");
    const read = await waitFor(() => {
      const found = document.querySelector<HTMLElement>("[data-saved-state]");
      if (found === null) throw new Error("not open");
      return found;
    });
    const looked = await within(read).findByRole("region", { name: "How it looked" });
    expect(await within(looked).findByText("Send note")).toBeInTheDocument();
    expect(within(looked).getByText("Not filled in")).toBeInTheDocument();
    expect(looked.querySelector("button, input, a, select, textarea, [role=button]")).toBeNull();
    expect(within(read).getByRole("heading", { name: "1 value differs from now" })).toBeVisible();
    const cells = within(read).getByRole("rowheader", { name: "Little egret › count" });
    expect(cells.closest("tr")).toHaveTextContent("Little egret › count27");
    const live = document.querySelector("[data-a2ui-drawing]");
    expect(live).toHaveAttribute("inert");
    expect(within(live as HTMLElement).getByText("North hide")).toBeInTheDocument();
    expect(store.agent.peek(BIRDS_ID)).toEqual(before);
    expect(called("a2ui.surface_restore")).toEqual([]);
  });

  it("says that the drawing alone differs where no value does", async () => {
    await strip();
    await saveNamed("At sunrise");
    await row("At sunrise");
    const drawing = BIRDS_COMPONENTS.map((one) =>
      one.id === "send" ? { ...one, label: "Send" } : one,
    );
    act(() =>
      store.agent.upsert(BIRDS_ID, {
        title: BIRDS_TITLE,
        components: drawing,
        state: birds(2, 1, 8),
      }),
    );
    await openRow("At sunrise");
    expect(await screen.findByRole("heading", { name: "No values differ from now" })).toBeVisible();
    expect(screen.getByText("Its drawing differs.")).toBeVisible();
  });

  it("opens a newer, a changed and a damaged one to read and says why", async () => {
    await begin();
    const [path = "", text = ""] = Object.entries(drive.states("harbor"))[0] ?? [];
    const beside = (name: string, as: string) =>
      drive.write("harbor", path.replace("At-sunrise", name), as);
    beside("Newer", text.replace('"format": 1', '"format": 2'));
    beside("Changed", text.replace('"count": "2"', '"count": "3"'));
    beside("Damaged", "{");
    await press(/^Saved states/);
    await press(/^Saved states/);

    await openRow("Newer");
    expect(
      await screen.findByText("Saved by a newer keeper. Update keeper to restore it."),
    ).toBeVisible();
    expect(screen.queryByRole("button", { name: /^Restore/ })).toBeNull();
    expect(screen.getAllByText("Little egret › count").length).toBeGreaterThan(0);
    await press("Saved states");
    await openRow("Damaged");
    expect(await screen.findByText(/is damaged, so it cannot be restored/)).toBeVisible();
    expect(screen.queryByRole("button", { name: /^Restore/ })).toBeNull();
    await press("Saved states");
    await openRow("Changed");
    expect(await screen.findByText("This file is not as keeper saved it.")).toBeVisible();
    expect(screen.getByRole("button", { name: "Restore beside" })).toBeEnabled();
  });

  it("says that a part could not be read, never that there is none", async () => {
    await strip();
    drive.write("harbor", "files/panels/Dawn-bird-count/2026-06-18-0712-A.panel.json", "{}");
    drive.setOffline(true);
    await press(/^Saved states/);
    expect(await screen.findByText(/Couldn’t load the saved states on Harbor/)).toBeVisible();
    expect(screen.queryByText(/keeper sees no saved states/)).toBeNull();
    expect(screen.getByRole("button", { name: /^Saved states$/ })).toBeInTheDocument();
    drive.setOffline(false);
    await press("Retry");
    await waitFor(() => expect(screen.queryByText(/Couldn’t load/)).toBeNull());
  });
});

describe("a panel that changes all the time", () => {
  it("is compared all the same, and its drives are read once", async () => {
    await strip();
    await saveNamed("At sunrise");
    await row("At sunrise");
    const looked = drive.calls.length;
    const kept = called("a2ui.kept_list").length;
    await openRow("At sunrise");
    let count = 10;
    const busy = setInterval(() => {
      count += 1;
      act(() => {
        store.agent.patch(BIRDS_ID, [{ path: "/state/birds/0/count", value: String(count) }]);
        draw(birds(count, 1, 8));
      });
    }, 60);
    try {
      const heading = { name: /^\d values? differs? from now$/ };
      expect(await screen.findByRole("heading", heading, { timeout: 3000 })).toBeVisible();
      await waitFor(() => expect(called("a2ui.kept_list").length).toBeGreaterThan(kept), {
        timeout: 3000,
      });
    } finally {
      clearInterval(busy);
    }
    // Gathered: not one reading for each redraw, and none of the drive but the file itself.
    expect(called("a2ui.kept_list").length - kept).toBeLessThan((count - 10) / 2);
    expect(drive.calls.length).toBe(looked);
  });
});

describe("restoring", () => {
  const begin = async () => {
    await strip();
    await saveNamed("At sunrise");
    await row("At sunrise");
    act(() => store.agent.patch(BIRDS_ID, [{ path: "/state/birds/0/count", value: "7" }]));
    await openRow("At sunrise");
    await screen.findByRole("button", { name: "Restore beside" });
  };

  it("beside draws a new panel nobody listens to, and leaves this one untouched", async () => {
    await begin();
    const before = store.agent.peek(BIRDS_ID);
    const [beside, here] = screen.getAllByRole("button", { name: /^Restore/ });
    expect([beside?.textContent, here?.textContent]).toEqual(["Restore beside", "Restore here"]);
    await press("Restore beside");
    expect(await screen.findByText(UNHEARD_SENTENCE)).toBeVisible();
    expect(
      await screen.findByText("“At sunrise” is restored beside.", {}, { timeout: 2_000 }),
    ).toBeInTheDocument();
    expect(store.agent.peek(BIRDS_ID)).toEqual(before);
    const copy =
      Object.keys(a2uiApp().store.getState().surfaces).find((id) => id !== BIRDS_ID) ?? "";
    expect(state(copy)).toEqual(birds(2, 1, 8));

    const drawing = await waitFor(() => {
      const found = document.querySelector<HTMLElement>(`[data-a2ui-drawing="${copy}"]`);
      if (!found || within(found).queryByLabelText("Field note") === null) throw new Error("yet");
      return found;
    });
    // Its fields can be used and its button rests.
    fireEvent.change(within(drawing).getByLabelText("Field note"), { target: { value: "x" } });
    expect(within(drawing).getByLabelText("Field note")).toHaveValue("x");
    expect(within(drawing).getByRole("button", { name: "Send note" })).toBeDisabled();
    const request = { event: "send_note", sourceComponentId: "send", context: {} };
    expect(a2uiApp().emitAction(copy, request)).toBe(false);
    expect(called("a2ui.action_emit")).toEqual([]);
  });

  it("here puts the present state by first, with what was typed, and Undo brings it back", async () => {
    await begin();
    act(() => a2uiApp().rememberDraft(BIRDS_ID, { note: NOTE }));
    await press("Restore here");
    expect(
      await screen.findByText(/is restored\. Your previous state is under Kept on this device\./),
    ).toBeVisible();
    expect(state()).toEqual(birds(2, 1, 8));
    // Typed text went to Rust before the restore was asked for.
    const order = store.calls.map(({ operation }) => operation);
    expect(order.lastIndexOf("a2ui.typed_keep")).toBeLessThan(
      order.indexOf("a2ui.surface_restore"),
    );
    expect(store.saved.kept().map(({ why }) => why)).toEqual(["restored_over"]);

    await press("Undo restore");
    expect(await screen.findByText("Your previous state is back.")).toBeVisible();
    expect(state()).toEqual(birds(7, 1, 8));
    await waitFor(() => expect(screen.getByLabelText("Field note")).toHaveValue(NOTE));
  });

  it("says at the panel whose word stands there: the saved state's, and T3's again after Undo", async () => {
    const origin = { told_by: "t3", t3_thread: "thread-1", agent: "Sedge" } as const;
    store.agent.upsert(BIRDS_ID, { components: BIRDS_COMPONENTS, state: birds(2, 1, 8), origin });
    await begin();
    const line = () => document.querySelector("[data-panel-origin]")?.textContent;
    const fromT3 = "T3 says it is from a conversation in T3. The agent says it is “Sedge”";
    await waitFor(() => expect(line()).toBe(fromT3));
    await press("Restore here");
    const saved = "The saved state says it is from a conversation in T3, by “Sedge”";
    await waitFor(() => expect(line()).toBe(saved));
    await press("Undo restore");
    await waitFor(() => expect(line()).toBe(fromT3));
  });

  it("here is refused, and nothing replaced, where what was typed cannot be put by", async () => {
    await begin();
    act(() => a2uiApp().rememberDraft(BIRDS_ID, { note: NOTE }));
    store.setLocked(true);
    await press("Restore here");
    expect(
      await screen.findByText("Couldn’t keep what you typed. Nothing was replaced."),
    ).toBeVisible();
    expect(called("a2ui.surface_restore")).toEqual([]);
    expect(state()).toEqual(birds(7, 1, 8));
    store.setLocked(false);
  });
});

describe("after a dismissal", () => {
  it("in the strip says where the state is, and Undo brings the panel back in its place", async () => {
    await strip();
    await press("Dismiss surface");
    expect(await screen.findByText("Kept on this device for up to 30 days")).toBeInTheDocument();
    expect(state()).toBeUndefined();
    await press("Undo");
    await screen.findByText("North hide");
    expect(called("a2ui.surface_restore")).toEqual([
      { kept_id: expect.any(String), here: BIRDS_ID },
    ]);
    expect(state()).toEqual(birds(2, 1, 8));
    expect(screen.queryByText(UNHEARD_SENTENCE)).toBeNull();
  });

  it("brings it back once, however often Undo is pressed while the notice fades", async () => {
    await strip();
    await press("Dismiss surface");
    const undo = await screen.findByRole("button", { name: "Undo" });
    await act(async () => {
      fireEvent.click(undo);
      fireEvent.click(undo);
    });
    await screen.findByText("North hide");
    expect(called("a2ui.surface_restore")).toHaveLength(1);
  });

  it("says it in a slot as well", async () => {
    await slotted();
    await press(`Dismiss ${BIRDS_TITLE}`);
    expect(await screen.findByText("Kept on this device for up to 30 days")).toBeInTheDocument();
    await press("Undo");
    await screen.findByText("North hide");
    expect(document.querySelector("[data-agent-surface]")).not.toBeNull();
  });

  it("brings a copy that stood in a slot back into it", async () => {
    await slotted();
    await saveNamed("At sunrise");
    await openRow("At sunrise");
    await press("Restore beside");
    await screen.findByText(UNHEARD_SENTENCE);
    const picker = () => screen.getByLabelText<HTMLSelectElement>("Agent surface to show");
    const copy = picker().value;
    await press(`Dismiss ${BIRDS_TITLE}`);
    await waitFor(() => expect(state(copy)).toBeUndefined());
    await press("Undo");
    await waitFor(() => expect(picker().value).toMatch(/^restored_/));
    const { panels } = panelsStore.getState();
    expect(panels.filter(({ target }) => target?.kind === "a2ui")).toEqual([]);
  });

  it("by the keyboard hands the focus to Undo, which waits, and then to the panel's bar", async () => {
    await strip();
    const dismiss = screen.getByRole("button", { name: "Dismiss surface" });
    dismiss.focus();
    // A key's click has no count.
    await act(async () => fireEvent.click(dismiss, { detail: 0 }));
    const undo = await screen.findByRole("button", { name: "Undo" });
    await waitFor(() => expect(undo).toHaveFocus());
    await act(async () => fireEvent.click(undo, { detail: 0 }));
    await waitFor(() =>
      expect(screen.getByRole("button", { name: /^Saved states/ })).toHaveFocus(),
    );
    expect(state()).toEqual(birds(2, 1, 8));
    // One that was said once more would stand for its twelve seconds.
    await waitFor(() => expect(screen.queryByRole("button", { name: "Undo" })).toBeNull(), {
      timeout: 4000,
    });
  });

  it("offers no Undo where its last state cannot be drawn, and says why", async () => {
    await strip();
    const { call } = store.transport;
    store.transport.call = async (operation, input) => {
      const answer = await call(operation, input);
      const [last] = store.saved.kept();
      if (operation === "a2ui.surface_delete" && last) store.saved.damage(last.id);
      return answer;
    };
    await press("Dismiss surface");
    expect(await screen.findByText("Kept on this device for up to 30 days")).toBeInTheDocument();
    expect(
      screen.getByText("This saved state is damaged, so it cannot be restored."),
    ).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
  });

  it("by the pointer leaves the focus where it was", async () => {
    await strip();
    const dismiss = screen.getByRole("button", { name: "Dismiss surface" });
    await act(async () => fireEvent.click(dismiss, { detail: 1 }));
    expect(await screen.findByRole("button", { name: "Undo" })).not.toHaveFocus();
  });
});

describe("in a journey slot", () => {
  it("has the same bar, and shows a copy restored beside in the slot, not in the strip", async () => {
    await slotted();
    await saveNamed("At sunrise");
    await openRow("At sunrise");
    // No room for both: the drawing is there still, and not seen.
    expect(document.querySelector("[data-a2ui-drawing]")).toHaveClass("hidden");
    await press("Restore beside");
    expect(await screen.findByText(UNHEARD_SENTENCE)).toBeVisible();
    const picker = screen.getByLabelText<HTMLSelectElement>("Agent surface to show");
    expect(picker.options).toHaveLength(2);
    expect(picker.value).toMatch(/^restored_/);
    const { panels } = panelsStore.getState();
    expect(panels.filter(({ target }) => target?.kind === "a2ui")).toEqual([]);
    fireEvent.change(picker, { target: { value: BIRDS_ID } });
    await waitFor(() => expect(screen.queryByText(UNHEARD_SENTENCE)).toBeNull());
  });
});

describe("a panel from another device", () => {
  it("says that no agent listens, and its buttons rest", async () => {
    await strip();
    expect(screen.queryByText(UNHEARD_SENTENCE)).toBeNull();
    expect(screen.getByRole("button", { name: "Send note" })).toBeEnabled();
    act(() => store.agent.adopt(BIRDS_ID));
    expect(await screen.findByText(UNHEARD_SENTENCE)).toBeVisible();
    expect(screen.getByRole("button", { name: "Send note" })).toBeDisabled();
  });
});

describe("what stays out of sight", () => {
  it("puts no title, name, value or typed text into a log or this window's memory", async () => {
    await strip();
    fireEvent.change(screen.getByLabelText("Field note"), { target: { value: NOTE } });
    drive.nextPut("silent");
    await saveNamed("At sunrise");
    await screen.findByRole("alert");
    drive.setSilent(false);
    drive.flush();
    await press("Send again");
    await screen.findByText(/is saved on Harbor/);
    drive.setOffline(true);
    forgetFoldersForTest();
    await press(/^Saved states/);
    expect(shell.reported.length).toBeGreaterThan(0);
    // The strip's own cookie names the surface by its id, as it always did; nothing names its title.
    const kept = [
      ...shell.reported,
      decodeURIComponent(readCookies()),
      JSON.stringify(window.localStorage ?? {}),
    ];
    for (const one of kept) expect(one).not.toMatch(/dawn.bird.count(?!")|sunrise|egret|reeds/i);
  });
});

describe("the command", () => {
  it("does what the bar's Save state does", async () => {
    await strip();
    act(() => saveStateCommand());
    expect(await form()).toBeInTheDocument();
  });

  it("says that no agent surface is on the screen where none is", async () => {
    render(<Toaster />);
    act(() => saveStateCommand());
    expect(await screen.findByText("No agent surface is open on the screen.")).toBeInTheDocument();
  });
});
