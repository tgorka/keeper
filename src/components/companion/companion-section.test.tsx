/**
 * Settings › Companion (companion E01 S6, E01-REQ-16): every state as one sentence and one next
 * step, what is said before the first connection, and the readers named before anything is saved.
 */
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import axe from "axe-core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  wireSettingsSet: vi.fn(),
  companionPinnedGet: vi.fn(async () => null),
  frontendErrorReport: vi.fn(async () => undefined),
}));

import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import { wireSettingsSet } from "@/lib/ipc/client";
import type { CompanionSettingsVm } from "@/lib/ipc/gen/CompanionSettingsVm";
import { companionStore, resetCompanionForTest } from "@/lib/stores/companion";
import { homeStore } from "@/lib/stores/hidden-views";
import { resetPinnedCompanionForTest } from "@/lib/stores/pinned-companion";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { homeVm } from "@/test/home-vm";
import {
  COMPANION_SENTENCE,
  companionFake,
  companionSettings,
  companionStatus,
} from "../../../dev/companion-fixture";
import { CompanionSection } from "./companion-section";
import {
  COMPANION_MACHINES,
  COMPANION_NOTE,
  COMPANION_SWITCH,
  KEEP_IS_A_FILE,
} from "./companion-words";

let calls: [string, unknown][] = [];
const named = (operation: string) => calls.filter(([one]) => one === operation).map(([, i]) => i);
let refuse: Record<string, unknown> = {};
/** What an answer is changed to on its way. */
let changed: Partial<CompanionSettingsVm> = {};

/** The section over a companion in state `scene`, once it was read. */
async function section(scene: string) {
  const companion = companionFake(scene, Date.UTC(2026, 11, 22));
  resetCoreClientForTest({
    call: async (operation: string, input: unknown) => {
      calls.push([operation, input]);
      if (operation in refuse) throw refuse[operation];
      const answer = await companion.call(operation, input);
      return operation === "companion.settings" ? { ...(answer as object), ...changed } : answer;
    },
  } as unknown as CoreClient);
  vi.mocked(wireSettingsSet).mockImplementation(async ({ companion: on }) => {
    companion.turn(on === true);
    return { companion: on } as Awaited<ReturnType<typeof wireSettingsSet>>;
  });
  const view = render(<CompanionSection open />);
  await waitFor(() => expect(calls.length).toBeGreaterThan(0));
  await act(async () => {});
  return view;
}
const said = () => screen.getByRole("status").textContent;
const press = async (name: string) => {
  const button = screen.getByRole("button", { name });
  button.focus();
  fireEvent.click(button);
  await act(async () => {});
};
const buttons = () =>
  screen.queryAllByRole("button").map((one) => one.getAttribute("aria-label") ?? one.textContent);

beforeEach(() => {
  calls = [];
  refuse = {};
  changed = {};
  resetCompanionForTest();
  resetPinnedCompanionForTest(null, true);
  homeStore.getState().applyHome(homeVm());
});
afterEach(() => {
  cleanup();
  resetCoreClientForTest();
  resetCompanionForTest();
  resetPinnedCompanionForTest(null, false);
});

describe("how the companion stands", () => {
  it.each([
    ["none", COMPANION_SENTENCE.not_running, "Start T3 Code, then check again.", "Check again"],
    ["command", COMPANION_SENTENCE.no_cli, "install it. Then check again", "Check again"],
    ["other", COMPANION_SENTENCE.not_yours, "Start T3 Code as yourself", "Check again"],
    ["version", COMPANION_SENTENCE.wrong_version, "check again", "Check again"],
    ["revoked", COMPANION_SENTENCE.revoked, "connect again", "Connect again"],
  ])("says what is the matter and one next step (%s)", async (scene, sentence, step, button) => {
    await section(scene);
    expect(said()).toContain(sentence);
    expect(said()).toContain(step);
    expect(buttons()).toEqual([button]);
    // Whose program it is stands there until keeper is connected to it.
    expect(screen.getByText(COMPANION_NOTE)).toBeInTheDocument();
    expect(COMPANION_NOTE).toMatch(/T3 Code: a separate program/);
  });

  it("looks again when asked to", async () => {
    await section("none");
    calls = [];
    await press("Check again");
    expect(named("companion.settings")).toHaveLength(1);
  });

  it("is not there in a keeper that has no companion", async () => {
    refuse["companion.settings"] = {
      code: "NOT_FOUND",
      reason: "unknown_operation",
      message: "no such operation, domain or entity",
      retryable: false,
    };
    expect((await section("off")).container).toBeEmptyDOMElement();
  });

  it("says that it could not be read, and lets the person ask again", async () => {
    refuse["companion.settings"] = {
      code: "UNAVAILABLE",
      reason: "starting",
      message: "keeper is still starting.",
      retryable: true,
    };
    await section("on");
    expect(screen.getByRole("alert")).toHaveTextContent("keeper is still starting.");
    refuse = {};
    await press("Check again");
    expect(screen.queryByRole("alert")).toBeNull();
    expect(said()).toContain("Connected to T3 Code 0.1.17");
  });
});

describe("the switch and the connection", () => {
  it("is off at first; switched on it finds T3 Code; connecting is a press of its own", async () => {
    await section("off");
    const toggle = screen.getByRole("switch", { name: "Use the companion on this computer" });
    expect(toggle).not.toBeChecked();
    expect(toggle).toHaveAccessibleDescription(/keeper reads nothing of T3 Code/);
    expect(buttons()).toEqual([]);

    fireEvent.click(toggle);
    await act(async () => {});
    expect(wireSettingsSet).toHaveBeenCalledWith({ companion: true });
    expect(companionStore.getState().on).toBe(true);
    expect(said()).toContain("Found T3 Code 0.1.17, at 127.0.0.1:4100.");
    expect(named("companion.connect")).toEqual([]);

    await press("Connect");
    expect(named("companion.connect")).toEqual([{}]);
    expect(said()).toContain("Connected to T3 Code 0.1.17");
    expect(screen.queryByText(COMPANION_NOTE)).toBeNull();
    expect(screen.getByText("You have not chosen any, so nothing is saved.")).toBeInTheDocument();

    expect(screen.getByRole("button", { name: "Disconnect" })).toHaveAccessibleDescription(
      /signs the companion window out/,
    );
    await press("Disconnect");
    expect(named("companion.disconnect")).toEqual([{}]);
    expect(buttons()).toEqual(["Connect"]);

    fireEvent.click(toggle);
    await act(async () => {});
    // The place on the map goes with it.
    expect(companionStore.getState().on).toBe(false);
  });

  it("shows the switch as it was answered, though the rest cannot be read after it", async () => {
    await section("on");
    refuse["companion.settings"] = {
      code: "UNAVAILABLE",
      reason: "starting",
      message: "keeper is still starting.",
      retryable: true,
    };
    const toggle = screen.getByRole("switch", { name: COMPANION_SWITCH });
    fireEvent.click(toggle);
    await act(async () => {});
    expect(toggle).not.toBeChecked();
    expect(buttons()).toEqual([]);
    expect(screen.getByRole("alert")).toHaveTextContent("keeper is still starting.");
  });

  it("shows the other machines only once the person says so, and gives that back again", async () => {
    await section("on");
    const others = () => screen.getByRole("switch", { name: COMPANION_MACHINES });
    expect(others()).not.toBeChecked();
    // What it reads, that it changes nothing, and how it is taken back, before the yes.
    expect(others()).toHaveAccessibleDescription(/titles, projects and what they wait for, never/);
    expect(others()).toHaveAccessibleDescription(/changes nothing there/);
    expect(others()).toHaveAccessibleDescription(/“keeper list”; switching this off gives it back/);
    expect(named("companion.other_machines")).toEqual([]);

    fireEvent.click(others());
    await act(async () => {});
    expect(named("companion.other_machines")).toEqual([{ on: true }]);
    expect(others()).toBeChecked();
    fireEvent.click(others());
    await act(async () => {});
    expect(named("companion.other_machines")).toEqual([{ on: true }, { on: false }]);
    expect(others()).not.toBeChecked();

    // Refused, it says why and stands as it is.
    refuse["companion.other_machines"] = {
      code: "REFUSED",
      reason: "companion_refused",
      message: "T3's command line did not answer in time.",
      retryable: false,
    };
    fireEvent.click(others());
    await act(async () => {});
    expect(screen.getByRole("alert")).toHaveTextContent("did not answer in time");
    expect(others()).not.toBeChecked();
  });

  it("offers no other machines while keeper is not connected, and says when they were taken back", async () => {
    await section("revoked");
    expect(screen.queryByRole("switch", { name: COMPANION_MACHINES })).toBeNull();
    cleanup();
    const sentence = "You took keeper's access to your other machines back in T3 Code.";
    changed = { otherMachines: { access: "taken_back", sentence } };
    await section("on");
    expect(screen.getByRole("switch", { name: COMPANION_MACHINES })).not.toBeChecked();
    expect(screen.getByText(sentence)).toBeInTheDocument();
  });

  it("lets the access to the other machines be given back where it could not be checked", async () => {
    const sentence = "keeper could not check its access to your other machines now.";
    changed = { otherMachines: { access: "unknown", sentence } };
    await section("on");
    expect(screen.getByText(sentence)).toBeInTheDocument();
    const others = screen.getByRole("switch", { name: COMPANION_MACHINES });
    expect(others).toBeChecked();
    fireEvent.click(others);
    await act(async () => {});
    expect(named("companion.other_machines")).toEqual([{ on: false }]);
  });

  it("says the companion's own sentence where connecting is refused", async () => {
    await section("revoked");
    refuse["companion.connect"] = {
      code: "REFUSED",
      reason: "companion_refused",
      message: "T3 Code gave more than keeper asked for.",
      retryable: false,
    };
    await press("Connect again");
    expect(screen.getByRole("alert")).toHaveTextContent("T3 Code gave more than keeper asked for.");
  });
});

describe("what is saved where", () => {
  const form = () => screen.getByRole("form", { name: "Choose what is saved" });
  const yes = () => within(form()).getByRole("button", { name: /^Save them/ });

  it("names the drive's readers before the yes, and sends back exactly those", async () => {
    await section("on");
    await press("Choose what is saved");
    expect(within(form()).getByLabelText("Conversations of")).toHaveFocus();
    // Nothing is chosen for the person.
    expect(within(form()).queryByRole("radio", { checked: true })).toBeNull();
    expect(yes()).toBeDisabled();

    fireEvent.click(within(form()).getByRole("radio", { name: "harbor" }));
    expect(yes()).toHaveAccessibleName("Save them in harbor");
    expect(yes()).toHaveAccessibleDescription(
      `Who can read harbor: Ada, Bo and Scout (agent). ${KEEP_IS_A_FILE}`,
    );
    fireEvent.change(within(form()).getByLabelText("Conversations of"), {
      target: { value: "ferry" },
    });
    fireEvent.click(yes());
    await act(async () => {});
    expect(named("companion.keep")).toEqual([
      {
        scope: "project",
        projectId: "ferry",
        drive: "d-harbor",
        readersSeen: ["ada", "bo", "scout"],
      },
    ]);
    expect(screen.queryByRole("form")).toBeNull();
    expect(screen.getByRole("list", { name: "Saved conversations" })).toHaveTextContent(
      /Ferry timetable \(ferry\): saved in harbor since/,
    );

    await press("Stop saving Ferry timetable (ferry)");
    expect(named("companion.keep")[1]).toEqual({
      scope: "project",
      projectId: "ferry",
      drive: null,
      readersSeen: [],
    });
    expect(screen.getByText("You have not chosen any, so nothing is saved.")).toBeInTheDocument();
  });

  it("offers no drive whose readers it does not know, and says what one lacks", async () => {
    await section("on");
    await press("Choose what is saved");
    const club = within(form()).getByRole("radio", { name: "club" });
    expect(club).toBeDisabled();
    expect(club).toHaveAccessibleDescription(/does not know who can read it/);
    expect(
      within(form()).getByRole("radio", { name: "papers (family)" }),
    ).toHaveAccessibleDescription(/does not keep its sessions folder yet/);
    fireEvent.keyDown(form(), { key: "Escape" });
    expect(screen.queryByRole("form")).toBeNull();
    expect(named("companion.keep")).toEqual([]);
    // The button that asked stands there anew, and has the focus again.
    expect(screen.getByRole("button", { name: "Choose what is saved" })).toHaveFocus();
  });

  it("asks again when the drive's readers changed, naming who is new", async () => {
    await section("readers");
    const list = screen.getByRole("list", { name: "Saved conversations" });
    expect(list).toHaveTextContent(/All projects: not saved\. Who can read harbor changed/);
    expect(list).toHaveTextContent("New since then: Bo. Look at who can read it, and choose again");
    await press("Choose again where All projects is saved");
    expect(within(form()).getByRole("radio", { name: "harbor" })).toBeChecked();
    fireEvent.click(yes());
    await act(async () => {});
    expect(named("companion.keep")).toEqual([
      { scope: "all", drive: "d-harbor", readersSeen: ["ada", "bo", "scout"] },
    ]);
    expect(list).toHaveTextContent(/All projects: saved in harbor/);
    expect(
      screen.getByRole("button", { name: "Change where All projects is saved" }),
    ).toHaveFocus();
  });

  it("says why nothing is written, and the step that puts it right", async () => {
    await section("zone");
    const list = screen.getByRole("list", { name: "Saved conversations" });
    expect(list).toHaveTextContent(/does not keep the sessions folder of harbor/);
    expect(list).toHaveTextContent("Open Files, and pin the sessions folder of harbor.");
    await press("Open Files");
    expect(primaryViewStore.getState().view).toBe("files");
    cleanup();

    await section("disk");
    expect(screen.getByRole("list", { name: "Saved conversations" })).toHaveTextContent(
      /keeper could not write to harbor.*Make room on the disk/,
    );
  });

  it("offers no Cancel while the conversations are being saved", async () => {
    await section("on");
    await press("Choose what is saved");
    fireEvent.click(within(form()).getByRole("radio", { name: "harbor" }));
    fireEvent.click(yes());
    expect(within(form()).getByRole("button", { name: "Cancel" })).toBeDisabled();
    fireEvent.keyDown(form(), { key: "Escape" });
    expect(form()).toBeInTheDocument();
    await act(async () => {});
  });

  it("takes no second yes for readers who came while the first was asked", async () => {
    await section("on");
    await press("Choose what is saved");
    fireEvent.click(within(form()).getByRole("radio", { name: "harbor" }));
    refuse["companion.keep"] = {
      code: "REFUSED",
      reason: "readers_changed",
      message: COMPANION_SENTENCE.readers_changed,
      retryable: false,
    };
    const { drives } = companionSettings(companionStatus("no_consent"));
    const eve = { id: "eve", name: "Eve", agent: false };
    changed = {
      drives: drives.map((one) => ({ ...one, readers: one.readers && [...one.readers, eve] })),
    };
    fireEvent.click(yes());
    await act(async () => {});
    expect(screen.getByRole("alert")).toHaveTextContent(COMPANION_SENTENCE.readers_changed);
    expect(form()).toHaveTextContent("Who can read that drive changed just now.");
    expect(yes()).toBeDisabled();
    fireEvent.submit(form());
    await act(async () => {});
    expect(named("companion.keep")).toHaveLength(1);

    fireEvent.click(within(form()).getByRole("radio", { name: "harbor" }));
    expect(form()).toHaveTextContent("Who can read harbor: Ada, Bo, Eve and Scout (agent).");
    refuse = {};
    fireEvent.click(yes());
    await act(async () => {});
    expect(named("companion.keep")[1]).toMatchObject({
      readersSeen: ["ada", "bo", "scout", "eve"],
    });
  });

  it("sends nothing for a project that is gone, and shows no other in its place", async () => {
    await section("on");
    await press("Choose what is saved");
    fireEvent.change(within(form()).getByLabelText("Conversations of"), {
      target: { value: "ferry" },
    });
    fireEvent.click(within(form()).getByRole("radio", { name: "harbor" }));
    refuse["companion.keep"] = { code: "INTERNAL", reason: "", message: "No.", retryable: true };
    changed = { projects: [] };
    fireEvent.click(yes());
    await act(async () => {});
    expect(within(form()).getByRole("alert")).toHaveTextContent("Choose again");
    expect(yes()).toBeDisabled();
    fireEvent.submit(form());
    await act(async () => {});
    expect(named("companion.keep")).toHaveLength(1);
  });

  it("says what stopped saving though what was chosen could not be read", async () => {
    changed = { choices: [] };
    await section("disk");
    expect(screen.getByText(/keeper could not write a conversation to the disk/)).toHaveTextContent(
      "Make room on the disk",
    );
    expect(screen.queryByText(/You have not chosen any/)).toBeNull();
  });

  it("does not call a drive gone that keeper has not opened yet", async () => {
    changed = {
      drives: [],
      status: {
        ...companionStatus(null),
        history: "starting",
        sentence: "keeper is still opening.",
      },
    };
    await section("zone");
    const list = screen.getByRole("list", { name: "Saved conversations" });
    expect(list).toHaveTextContent(/All projects: waiting\. keeper is still opening its drive/);
    expect(list).not.toHaveTextContent(/not on this device|not saved/);
  });

  it("says that a drive is gone, and claims no saving where the folder is not kept", async () => {
    changed = { drives: [] };
    await section("zone");
    expect(screen.getByRole("list", { name: "Saved conversations" })).toHaveTextContent(
      /The drive it was saved in is not on this device.*Change where it is saved/,
    );
    expect(screen.queryByRole("button", { name: "Open Files" })).toBeNull();
    cleanup();

    const choice = {
      scope: "all" as const,
      projectId: null,
      projectTitle: null,
      drive: "d-family",
      readersSeen: ["ada"],
      sinceMs: 0,
      stopped: null,
    };
    changed = { choices: [choice] };
    await section("on");
    expect(screen.getByRole("list", { name: "Saved conversations" })).toHaveTextContent(
      /All projects: not saved\. This device does not keep the sessions folder of papers/,
    );
  });

  it("claims no saving while keeper is not connected, and still lets a yes be taken back", async () => {
    await section("taken");
    const list = screen.getByRole("list", { name: "Saved conversations" });
    expect(list).toHaveTextContent("All projects: chosen for harbor.");
    expect(list).not.toHaveTextContent(/saved in/);
    expect(list.querySelector("[data-slot=lamp]")).toBeNull();
    expect(screen.getByText(/keeper is not connected, so nothing is saved now/)).toBeVisible();
    expect(buttons()).toEqual(["Connect again", "Stop saving All projects"]);

    await press("Stop saving All projects");
    expect(named("companion.keep")).toEqual([{ scope: "all", drive: null, readersSeen: [] }]);
    expect(screen.queryByRole("list", { name: "Saved conversations" })).toBeNull();
    // What was pressed is gone, and what it stood in.
    expect(screen.getByRole("heading", { name: "Companion" })).toHaveFocus();
  });

  it("lets a yes be taken back while T3 Code does not run, and with the switch off", async () => {
    await section("down");
    expect(said()).toContain(COMPANION_SENTENCE.not_running);
    expect(buttons()).toEqual(["Check again", "Stop saving All projects"]);

    fireEvent.click(screen.getByRole("switch", { name: COMPANION_SWITCH }));
    await act(async () => {});
    expect(screen.getByRole("switch", { name: COMPANION_SWITCH })).not.toBeChecked();
    const list = screen.getByRole("list", { name: "Saved conversations" });
    expect(list).toHaveTextContent("All projects: chosen for harbor.");
    expect(buttons()).toEqual(["Stop saving All projects"]);
    await press("Stop saving All projects");
    expect(named("companion.keep")).toEqual([{ scope: "all", drive: null, readersSeen: [] }]);
    expect(screen.queryByRole("alert")).toBeNull();
    expect(screen.queryByRole("list", { name: "Saved conversations" })).toBeNull();
  });

  it("calls a chosen project by its name while nothing is heard of T3 Code", async () => {
    const chosen = (projectId: string, projectTitle: string | null) => ({
      scope: "project" as const,
      projectId,
      projectTitle,
      drive: "d-harbor",
      readersSeen: ["ada", "bo", "scout"],
      sinceMs: 0,
      stopped: null,
    });
    const choices = [
      chosen("mcp:1", "Harbor plan"),
      chosen("mcp:2", "Ferry"),
      chosen("mcp:3", null),
    ];
    changed = { choices, projects: [] };
    await section("down");
    const list = () => screen.getByRole("list", { name: "Saved conversations" });
    const heard = () =>
      within(list())
        .getAllByRole("listitem")
        .map((one) => one.textContent);
    expect(heard()).toEqual([
      "Harbor plan: chosen for harbor.Stop saving",
      "Ferry: chosen for harbor.Stop saving",
      "One project: chosen for harbor.Stop saving",
    ]);
    fireEvent.click(screen.getByRole("switch", { name: COMPANION_SWITCH }));
    await act(async () => {});
    expect(buttons()).toEqual([
      "Stop saving Harbor plan",
      "Stop saving Ferry",
      "Stop saving One project",
    ]);
    cleanup();

    // T3 Code lists its projects, and one chosen is not among them.
    changed = { choices: choices.slice(1) };
    resetCompanionForTest();
    await section("on");
    expect(list()).toHaveTextContent(/Ferry, a project that is gone: saved in harbor/);
    expect(list()).toHaveTextContent(/A project that is gone: saved in harbor/);
  });

  it("takes the question away with the connection", async () => {
    await section("on");
    await press("Choose what is saved");
    fireEvent.click(within(form()).getByRole("radio", { name: "harbor" }));
    fireEvent.click(yes());
    await act(async () => {});
    await press("Change where All projects is saved");
    await press("Disconnect");
    expect(screen.queryByRole("form")).toBeNull();
    expect(buttons()).toEqual(["Connect", "Stop saving All projects"]);
    expect(screen.getByRole("heading", { name: "Companion" })).toHaveFocus();
    await press("Connect");
    expect(screen.queryByRole("form")).toBeNull();
  });

  it("keeps the focus on something when nothing can be chosen, and when a choice goes", async () => {
    changed = { drives: [], projects: [] };
    await section("on");
    await press("Choose what is saved");
    const cancel = within(form()).getByRole("button", { name: "Cancel" });
    expect(cancel).toHaveFocus();
    expect(cancel).toHaveAccessibleDescription(/No drive is on this device/);
    cleanup();

    changed = {};
    resetCompanionForTest();
    await section("readers");
    await press("Stop saving All projects");
    expect(screen.getByRole("button", { name: "Choose what is saved" })).toHaveFocus();
  });

  it("does not take a drive for chosen when nobody knows who reads it", async () => {
    const { drives } = companionSettings(companionStatus("readers_changed"));
    changed = { drives: drives.map((one) => ({ ...one, readers: null })) };
    await section("readers");
    await press("Choose again where All projects is saved");
    expect(within(form()).queryByRole("radio", { checked: true })).toBeNull();
    expect(yes()).toHaveAccessibleName("Save them");
    expect(yes()).toBeDisabled();
    expect(within(form()).getByRole("button", { name: "Cancel" })).toHaveFocus();
  });

  it("breaks no rule of access, asked or not", async () => {
    const { container } = await section("readers");
    const violations = async () =>
      (await axe.run(container)).violations.map(({ id, nodes }) => [id, nodes[0]?.html]);
    expect(await violations()).toEqual([]);
    await press("Choose again where All projects is saved");
    expect(await violations()).toEqual([]);
  });
});
