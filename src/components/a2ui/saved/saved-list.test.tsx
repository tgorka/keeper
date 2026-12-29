/**
 * The list of saved states (D-125) in the real strip and bar over the in-memory store and drives: what changed
 * in each, another name, removal and its way back, and where the person stays meanwhile.
 */
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const shell = vi.hoisted(() => ({
  drive: null as null | import("@/lib/stores/a2ui/memory-drive").MemoryDrive["shell"],
  reported: [] as string[],
  read: [] as string[],
}));
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  filesReadonlyRoots: async () => shell.drive?.filesReadonlyRoots() ?? [],
  filesReadonlyGet: async (domain: string, id: string) => shell.drive?.filesReadonlyGet(domain, id),
  filesReadonlyText: async (domain: string, id: string) => {
    shell.read.push(id);
    return shell.drive?.filesReadonlyText(domain, id);
  },
}));
vi.mock("@/lib/crash-report", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/crash-report")>()),
  reportFrontendError: (source: string, error: unknown) => {
    shell.reported.push(`${source} ${error instanceof Error ? error.message : String(error)}`);
  },
}));

import { PanelStrip } from "@/components/layout/panel-strip";
import { readCookies, writeCookie } from "@/components/ui/cookie-writer";
import { Toaster } from "@/components/ui/sonner";
import { resetCoreClientForTest } from "@/lib/core";
import { createMemoryDrive, MEMORY_SERVER, type MemoryDrive } from "@/lib/stores/a2ui/memory-drive";
import { setPrincipalForTest } from "@/lib/stores/a2ui/memory-graph";
import { forgetFoldersForTest } from "@/lib/stores/a2ui/saved-files";
import { type DrivePlace, rememberPlace } from "@/lib/stores/a2ui/saved-places";
import { forgetSavesForTest } from "@/lib/stores/a2ui/saves-on-their-way";
import { forgetComparedForTest } from "@/lib/stores/a2ui/state-changes";
import { forgetMarksForTest } from "@/lib/stores/a2ui/state-marks";
import { resetA2uiAppForTest, startA2uiSurfaces } from "@/lib/stores/a2ui-app";
import {
  createMemoryA2uiTransport,
  type MemoryA2uiTransport,
} from "@/lib/stores/a2ui-memory-transport";
import { panelsStore, resetPanelsStoreForTest } from "@/lib/stores/panels";
import {
  BIRDS_COMPONENTS,
  BIRDS_ID,
  BIRDS_TITLE,
  birds,
  HARBOR as FIXTURE_HARBOR,
  MARSH as FIXTURE_MARSH,
} from "../../../../dev/a2ui-saved-fixture";
import { savedStatesCommand } from "./commands";

const HARBOR = { ...FIXTURE_HARBOR, hasGraph: false };
const MARSH = { ...FIXTURE_MARSH, hasGraph: false };

const NOTE = "Two egrets flew back over the reeds.";
const FOLDER = "files/panels/Dawn-bird-count";

let store: MemoryA2uiTransport;
let drive: MemoryDrive;

const draw = (state: Record<string, unknown>, components = BIRDS_COMPONENTS) =>
  store.agent.upsert(BIRDS_ID, { title: BIRDS_TITLE, components, state });
/** A file as a save of now makes it, `clock` its time that day. */
async function save(domain: string, clock: string, name: string): Promise<string> {
  const { text } = await store.transport.call("a2ui.state_export", { surface_id: BIRDS_ID });
  return drive.write(domain, `${FOLDER}/2026-06-18-${clock}-${name}.panel.json`, text);
}
const keep = (clock: string) => {
  store.setNow(new Date(`2026-06-18T${clock.slice(0, 2)}:${clock.slice(2)}:00`).getTime());
  return store.transport.call("a2ui.state_keep", { surface_id: BIRDS_ID });
};
const chooseMarsh = () =>
  rememberPlace({
    server: MEMORY_SERVER,
    domain: "marshwatch",
    drive: "marshwatch",
    readers: [],
  } as unknown as DrivePlace);

async function strip() {
  resetA2uiAppForTest(store.transport);
  startA2uiSurfaces();
  panelsStore.getState().presentPanel({ kind: "a2ui", surfaceId: BIRDS_ID });
  const view = render(
    <>
      <PanelStrip />
      <Toaster />
    </>,
  );
  await screen.findByText("North hide");
  await screen.findByRole("button", { name: /^Saved states/ });
  /** As the window does where another view has no place for panels. */
  const leave = () =>
    view.rerender(
      <>
        {null}
        <Toaster />
      </>,
    );
  return { leave };
}
const press = async (name: string | RegExp, within_: HTMLElement = document.body) => {
  const button = await within(within_).findByRole("button", { name });
  await act(async () => fireEvent.click(button));
};
const rows = () => [...document.querySelectorAll<HTMLElement>("[data-saved-row]")];
/** Each row's name and what changed in it. */
const told = () =>
  rows().map((row) => {
    const [name, , since] = [...row.querySelectorAll("bdi, time, .text-meta")];
    const words = [...(since?.childNodes ?? [])].filter((one) => one.nodeType === Node.TEXT_NODE);
    return `${name?.textContent}: ${words.map((one) => one.textContent).join("")}`;
  });
const row = (name: string) => {
  const found = rows().find((one) => one.querySelector("bdi")?.textContent === name);
  if (found === undefined) throw new Error(`no row ${name}`);
  return found;
};
const item = (name: string) => row(name).closest("li") as HTMLElement;
const listed = async (count: number) => {
  await waitFor(() => {
    expect(rows()).toHaveLength(count);
    expect(document.body).not.toHaveTextContent("Comparing…");
  });
};
/** Three states on Harbor and two here, the list open. */
async function begin() {
  draw(birds(2, 1, 8));
  await save("harbor", "0650", "At-sunrise");
  draw(birds(4, 2, 12));
  await save("harbor", "0712", "First-sweep");
  await keep("0728");
  draw(birds(6, 3, 12));
  await save("harbor", "0735", "After-the-mist");
  await keep("0748");
  const view = await strip();
  await press(/^Saved states/);
  await listed(5);
  return view;
}
const more = (name: string) => press(/^More for/, item(name));
const said = (text: Parameters<typeof screen.findByText>[0]) => screen.findByText(text);
/** What is said is isolated by marks nobody sees. */
const words = (text: string) => (content: string) =>
  content.replace(/[\u2068\u2069]/g, "") === text;
const count = () => screen.getByRole("button", { name: /^Saved states/ }).textContent;

beforeEach(() => {
  setPrincipalForTest("ann");
  resetPanelsStoreForTest();
  forgetFoldersForTest();
  forgetMarksForTest();
  forgetComparedForTest();
  forgetSavesForTest();
  writeCookie("keeper_a2ui_save_place=; path=/; max-age=0");
  shell.reported.length = 0;
  shell.read.length = 0;
  store = createMemoryA2uiTransport();
  drive = createMemoryDrive([HARBOR, MARSH]);
  shell.drive = drive.shell;
  resetCoreClientForTest(drive.client);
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

describe("what the list says (D-125)", () => {
  it("is what changed since the one before it in its group, and nothing of what was typed", async () => {
    draw(birds(2, 1, 8));
    await save("harbor", "0650", "At-sunrise");
    draw(birds(4, 2, 12));
    await save("harbor", "0712", "First-sweep");
    await save("harbor", "0713", "Once-more");
    draw(
      birds(4, 2, 12),
      BIRDS_COMPONENTS.map((one) => (one.id === "send" ? { ...one, label: "Send it" } : one)),
    );
    await save("harbor", "0720", "Another-button");
    drive.write("harbor", `${FOLDER}/2026-06-18-0730-Broken.panel.json`, "{");
    await keep("0740");
    await strip();
    fireEvent.change(screen.getByLabelText("Field note"), { target: { value: NOTE } });
    await act(
      async () => void (await store.transport.call("a2ui.state_keep", { surface_id: BIRDS_ID })),
    );
    await press(/^Saved states/);
    await listed(7);
    expect(told()).toEqual([
      "Broken: Comparison unavailable",
      "Another button: The drawing changed",
      "Once more: No values changed",
      "First sweep: 3 values changed",
      "At sunrise: First saved state",
      "Saved by you: No values changed",
      "Saved by you: First local copy",
    ]);
    expect(row("First sweep")).toHaveAccessibleName(
      /^First sweep, .*2026.*7:12.*,\s*3 values changed\s*since the state before it$/,
    );
  });

  it("is said of twenty states, each read once whatever is done with one", async () => {
    for (let n = 0; n < 20; n += 1) {
      draw(birds(n, Math.floor(n / 2), 1));
      await save("harbor", `07${String(n + 10)}`, `Count-${n}`);
    }
    await strip();
    await press(/^Saved states/);
    await listed(20);
    expect(told().slice(-3)).toEqual([
      "Count 2: 2 values changed",
      "Count 1: 1 value changed",
      "Count 0: First saved state",
    ]);
    expect(count()).toBe("Saved states 20");
    expect(shell.read).toHaveLength(20);
    await more("Count 9");
    await press("Delete", item("Count 9"));
    await listed(19);
    // What changed since the one that is before it now.
    expect(told()[9]).toBe("Count 10: 2 values changed");
    expect(shell.read).toHaveLength(20);
  });

  it("has a group for each drive with its count, the newest first, and says no number of what failed", async () => {
    draw(birds(2, 1, 8));
    await chooseMarsh();
    await save("harbor", "0650", "Mine");
    await save("marshwatch", "0640", "Old");
    await save("marshwatch", "0700", "New");
    await keep("0705");
    await strip();
    await press(/^Saved states/);
    await listed(4);
    const groups = () =>
      screen.getAllByRole("heading", { level: 4 }).map((heading) => heading.textContent);
    expect(groups()).toEqual(["Saved on Harbor1", "Saved on Marsh watch2", "Kept on this device1"]);
    expect(told().map((one) => one.split(":")[0])).toEqual(["Mine", "New", "Old", "Saved by you"]);

    const ls = vi.spyOn(drive.client, "call").mockRejectedValue(new Error("no answer"));
    await press(/^Saved states/);
    await press(/^Saved states/);
    expect(await said(/Couldn’t load the saved states on your drives/)).toBeVisible();
    expect(groups()).toEqual(["Kept on this device1"]);
    expect(count()).toBe("Saved states ");
    ls.mockRestore();
    await press("Retry");
    await listed(4);
    expect(count()).toBe("Saved states 4");
  });

  it("says of one drive that it failed, without a number, beside what could be read", async () => {
    draw(birds(2, 1, 8));
    await save("harbor", "0650", "At-sunrise");
    await keep("0705");
    drive.setOffline(true);
    await strip();
    await press(/^Saved states/);
    expect(await said(/Couldn’t load the saved states on Harbor/)).toBeVisible();
    const headings = screen.getAllByRole("heading", { level: 4 });
    expect(headings.map((one) => one.textContent)).toEqual([
      "Saved on Harbor",
      "Kept on this device1",
    ]);
    expect(count()).toBe("Saved states ");
    drive.setOffline(false);
    await press("Retry");
    await listed(2);
  });
});

describe("a save that waited on this device", () => {
  it("waits no more once the list has it, whatever name it gets and though it is deleted", async () => {
    draw(birds(2, 1, 8));
    await strip();
    drive.nextPut("refused");
    await press("Save state");
    const form = await screen.findByRole("form", { name: "Where should keeper save this state?" });
    fireEvent.change(within(form).getByLabelText("State name"), { target: { value: "At dusk" } });
    await press("Save state", form);
    const waits = () => screen.queryByText(/has not arrived on/);
    await waitFor(() =>
      expect(waits()).toHaveTextContent("At dusk has not arrived on Harbor yet."),
    );
    drive.flush();
    await press(/^Saved states/);
    await press(/^Saved states/);
    await listed(1);
    expect(waits()).toBeNull();
    await more("At dusk");
    await press("Rename…", item("At dusk"));
    const field = within(item("At dusk")).getByLabelText("New name");
    fireEvent.change(field, { target: { value: "At nightfall" } });
    await act(async () => fireEvent.submit(field.closest("form") as HTMLElement));
    await said(words("“At dusk” is now called “At nightfall”."));
    expect(waits()).toBeNull();
    await more("At nightfall");
    await press("Delete", item("At nightfall"));
    await said(words("“At nightfall” is deleted from Harbor."));
    expect(waits()).toBeNull();
    expect(screen.getByText(/keeper sees no saved states of this panel/)).toBeVisible();
  });
});

describe("another name", () => {
  const rename = async (from: string, to: string) => {
    await more(from);
    await press("Rename…", item(from));
    const field = within(item(from)).getByLabelText("New name");
    expect(field).toHaveFocus();
    expect(field).toHaveValue(from);
    fireEvent.change(field, { target: { value: to } });
    await act(async () => fireEvent.submit(field.closest("form") as HTMLElement));
  };

  it("is the file's alone: its content, its place in the list and the focus stay", async () => {
    await begin();
    const before = drive.states("harbor");
    const order = told();
    await rename("First sweep", "Second [sweep]");
    expect(await said(words("“First sweep” is now called “Second sweep”."))).toBeVisible();
    await waitFor(() => expect(row("Second sweep")).toHaveFocus());
    const old = `${FOLDER}/2026-06-18-0712-First-sweep.panel.json`;
    const { [old]: text, ...others } = before;
    expect(drive.states("harbor")).toEqual({
      ...others,
      [`${FOLDER}/2026-06-18-0712-Second-sweep.panel.json`]: text,
    });
    await listed(5);
    expect(told()).toEqual(order.map((one) => one.replace("First sweep", "Second sweep")));
    expect(within(item("Second sweep")).queryByRole("form")).toBeNull();
  });

  it("is told as the file has it, where it was too long for a drive", async () => {
    await begin();
    await rename("First sweep", "🐦".repeat(60));
    const [path = ""] = Object.keys(drive.states("harbor")).filter((one) => one.includes("0712"));
    const birds = [...path].filter((one) => one === "🐦").length;
    expect(birds).toBeLessThan(60);
    expect(await said(words(`“First sweep” is now called “${"🐦".repeat(birds)}”.`))).toBeVisible();
    await waitFor(() => expect(row("🐦".repeat(birds))).toHaveFocus());
  });

  it("that is taken is told in the form, which keeps what was typed", async () => {
    await begin();
    await save("harbor", "0712", "Taken");
    await rename("First sweep", "taken");
    const alert = await within(item("First sweep")).findByRole("alert");
    expect(alert).toHaveTextContent("This name is taken. Give it another one.");
    const field = within(item("First sweep")).getByLabelText("New name");
    expect(field).toHaveValue("taken");
    expect(field).toHaveAccessibleDescription(/This name is taken/);
    expect(Object.keys(drive.states("harbor"))).toHaveLength(4);
  });

  it("without the server is not given, and says so", async () => {
    await begin();
    const before = drive.states("harbor");
    drive.setOffline(true);
    await rename("First sweep", "Second sweep");
    expect(await said("The drive cannot be reached right now. Nothing was renamed.")).toBeVisible();
    expect(drive.states("harbor")).toEqual(before);
  });

  it("rests its row until the list has it, and is no change by somebody else", async () => {
    await begin();
    const letGo = hold("accounts.domains");
    await rename("First sweep", "Second sweep");
    await said(words("“First sweep” is now called “Second sweep”."));
    await more("First sweep");
    const remove = button("Delete", item("First sweep"));
    expect(rests(remove)).toBe(true);
    await act(async () => fireEvent.click(remove));
    // The other rows do not wait for it.
    await more("At sunrise");
    expect(rests(button("Delete", item("At sunrise")))).toBe(false);
    await letGo();
    await waitFor(() => expect(row("Second sweep")).toBeVisible());
    await more("Second sweep");
    await press("Delete", item("Second sweep"));
    expect(await said(words("“Second sweep” is deleted from Harbor."))).toBeVisible();
    expect(document.body).not.toHaveTextContent("Somebody changed");
  });

  it("whose answer nobody can look up is never told as not done", async () => {
    await begin();
    drive.loseNextChange("cut");
    await rename("First sweep", "Second sweep");
    expect(await said(/it does not know whether “First sweep” was renamed/)).toBeVisible();
    expect(document.body).not.toHaveTextContent("Nothing was renamed");
  });

  it("of a file somebody removed meanwhile says so, and the list is as it is now", async () => {
    await begin();
    const id = row("First sweep").dataset.savedRow?.split(":").pop() ?? "";
    drive.change("harbor", id, null);
    await rename("First sweep", "Second sweep");
    expect(
      await said(/“First sweep” is not there any more\. Somebody moved or removed it/),
    ).toBeVisible();
    await listed(4);
    expect(document.activeElement).toBe(rows()[0]);
  });

  it("is left by Escape, first the form and then the list", async () => {
    await begin();
    await more("First sweep");
    await press("Rename…", item("First sweep"));
    fireEvent.keyDown(document.activeElement as Element, { key: "Escape" });
    const button = within(item("First sweep")).getByRole("button", { name: /^More for/ });
    expect(button).toHaveFocus();
    expect(button).toHaveAttribute("aria-expanded", "false");
    expect(button).toHaveAccessibleName(/^More for First sweep at .*07:12/);
    // Home and the arrows are the field's own while it has the focus.
    fireEvent.keyDown(button, { key: "Escape" });
    await waitFor(() => expect(rows()).toEqual([]));
  });
});

describe("removal", () => {
  it("on the own drive is done at once, the next row has the focus, and Undo brings the same back", async () => {
    await begin();
    const before = drive.states("harbor");
    await more("First sweep");
    await press("Delete", item("First sweep"));
    expect(await said(words("“First sweep” is deleted from Harbor."))).toBeVisible();
    await listed(4);
    expect(row("At sunrise")).toHaveFocus();
    expect(count()).toBe("Saved states 4");
    expect(Object.keys(drive.states("harbor"))).toHaveLength(2);
    // As a press in a browser does.
    act(() => button("Undo").focus());
    await press("Undo");
    expect(await said(words("“First sweep” is back on Harbor."))).toBeVisible();
    await listed(5);
    expect(drive.states("harbor")).toEqual(before);
    expect(row("First sweep")).toHaveFocus();
  });

  it("keeps Undo where the drive cannot be reached for it", async () => {
    await begin();
    await more("First sweep");
    await press("Delete", item("First sweep"));
    await listed(4);
    drive.setOffline(true);
    await press("Undo");
    expect(
      await said(/“First sweep” was not brought back\. The drive cannot be reached right now/),
    ).toBeVisible();
    drive.setOffline(false);
    await press("Undo");
    await listed(5);
  });

  it("on a drive others read asks first, naming the file and the drive, Cancel in focus", async () => {
    draw(birds(2, 1, 8));
    await chooseMarsh();
    await save("marshwatch", "0700", "At-sunrise");
    await strip();
    await press(/^Saved states/);
    await listed(1);
    await more("At sunrise");
    await press("Delete…", item("At sunrise"));
    const asked = within(item("At sunrise")).getByRole("group");
    expect(asked).toHaveAccessibleName("Delete “At sunrise” from Marsh watch?");
    const cancel = within(asked).getByRole("button", { name: "Cancel" });
    expect(cancel).toHaveFocus();
    expect(cancel).toHaveAccessibleDescription(
      /The file 2026-06-18-0700-At-sunrise\.panel\.json goes for everybody who reads Marsh watch\./,
    );
    expect(Object.keys(drive.states("marshwatch"))).toHaveLength(1);
    await act(async () => fireEvent.click(cancel));
    expect(within(item("At sunrise")).getByRole("button", { name: /^More for/ })).toHaveFocus();
    await more("At sunrise");
    await press("Delete…", item("At sunrise"));
    await press("Delete", item("At sunrise"));
    expect(await said(words("“At sunrise” is deleted from Marsh watch."))).toBeVisible();
    expect(drive.states("marshwatch")).toEqual({});
    // Nothing is left to have the focus.
    await waitFor(() =>
      expect(screen.getByRole("heading", { level: 3, name: "Saved states" })).toHaveFocus(),
    );
  });

  it("of a kept state asks first, for nothing brings it back, and offers no other name", async () => {
    await begin();
    const [newest] = store.saved.kept();
    const last = rows()[3] as HTMLElement;
    const its = last.closest("li") as HTMLElement;
    await press(/^More for/, its);
    expect(within(its).queryByRole("button", { name: "Rename…" })).toBeNull();
    await press("Delete local copy…", its);
    expect(within(its).getByRole("button", { name: "Cancel" })).toHaveAccessibleDescription(
      /on this device alone, and nothing brings it back/,
    );
    expect(store.saved.kept()).toHaveLength(2);
    await press("Delete", its);
    expect(await said(words("“Saved by you” is deleted from this device."))).toBeVisible();
    await listed(4);
    expect(store.saved.kept().map(({ id }) => id)).not.toContain(newest?.id);
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
    expect(rows()[3]).toHaveFocus();
  });

  it("is not offered where the person may only read", async () => {
    drive.setDomains([{ ...HARBOR, writable: false }]);
    await begin();
    expect(within(item("First sweep")).queryByRole("button", { name: /^More for/ })).toBeNull();
    expect(within(item("Saved by you")).getByRole("button", { name: /^More for/ })).toBeVisible();
  });
});

/** Holds the answers of `operation` until it is let go. */
function hold(operation: string) {
  let letGo = () => {};
  const until = new Promise<void>((resolve) => {
    letGo = resolve;
  });
  const { call } = drive.client as {
    call: (operation: string, input: unknown) => Promise<unknown>;
  };
  const spy = vi.spyOn(drive.client, "call").mockImplementation((async (
    asked: string,
    input: unknown,
  ) => {
    // A refusal is held as an answer is.
    const [answer] = await Promise.allSettled([call(asked, input)]);
    if (asked === operation) await until;
    if (answer.status === "rejected") throw answer.reason;
    return answer.value;
  }) as never);
  return async () => {
    await act(async () => letGo());
    spy.mockRestore();
  };
}
const rests = (button: HTMLElement) => button.getAttribute("aria-disabled") === "true";
const button = (name: string | RegExp, within_: HTMLElement = document.body) =>
  within(within_).getByRole("button", { name });

/** A notice over the window. */
const over = async (text: string) =>
  waitFor(() => {
    const all = [...document.querySelectorAll<HTMLElement>("[data-sonner-toast]")];
    const found = all.find((one) => one.textContent?.replace(/[\u2068\u2069]/g, "").includes(text));
    if (found === undefined) throw new Error(`nothing over the window says ${text}`);
    return found;
  });
const everyPanel = async () => {
  await act(async () => savedStatesCommand());
  return screen.findByRole("dialog", { name: "Saved states of agent surfaces" });
};
const closeDialog = async () => {
  await act(async () => fireEvent.click(screen.getByRole("button", { name: "Close" })));
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
};

describe("an act that ends after what it was done in is gone", () => {
  const DELETED = "“First sweep” is deleted from Harbor.";
  const PATH = `${FOLDER}/2026-06-18-0712-First-sweep.panel.json`;
  /** Its `Undo` is over the window as well, brings the file back and says so. */
  const undoOver = async () => {
    expect(drive.states("harbor")).not.toHaveProperty(PATH);
    await press("Undo", await over(DELETED));
    await over("“First sweep” is back on Harbor.");
    expect(drive.states("harbor")).toHaveProperty(PATH);
  };

  it("is said over the window with its Undo, where the list of every panel was closed", async () => {
    draw(birds(2, 1, 8));
    await save("harbor", "0712", "First-sweep");
    render(<Toaster />);
    resetA2uiAppForTest(store.transport);
    startA2uiSurfaces();
    await everyPanel();
    await waitFor(() => expect(rows()).toHaveLength(1));
    const letGo = hold("files.delete");
    await more("First sweep");
    await press("Delete", item("First sweep"));
    await closeDialog();
    await letGo();
    await undoOver();
  });

  it("is undone once, however often Undo is pressed while its notice fades", async () => {
    const { leave } = await begin();
    const letGo = hold("files.delete");
    await more("First sweep");
    await press("Delete", item("First sweep"));
    act(leave);
    await letGo();
    const undo = button("Undo", await over(DELETED));
    await act(async () => {
      fireEvent.click(undo);
      fireEvent.click(undo);
    });
    await over("“First sweep” is back on Harbor.");
    const sent = drive.calls.filter(({ operation }) => operation === "files.reverse");
    expect(sent).toHaveLength(1);
    expect(document.body).not.toHaveTextContent("Another file has the name");
  });

  it.each([
    "Close",
    "Restore beside",
  ])("is said above a state of every panel's list that was opened meanwhile, before %s", async (leave) => {
    draw(birds(2, 1, 8));
    await save("harbor", "0650", "At-sunrise");
    await save("harbor", "0712", "First-sweep");
    render(<Toaster />);
    resetA2uiAppForTest(store.transport);
    startA2uiSurfaces();
    const dialog = await everyPanel();
    await waitFor(() => expect(rows()).toHaveLength(2));
    const letGo = hold("files.delete");
    await more("First sweep");
    await press("Delete", item("First sweep"));
    await act(async () => fireEvent.click(row("At sunrise")));
    const beside = await within(dialog).findByRole("button", { name: "Restore beside" });
    await letGo();
    const line = await within(dialog).findByText(words(DELETED));
    // No style is loaded here: what is hidden is so by its class.
    expect(line.closest(".hidden")).toBeNull();
    expect(document.querySelector("[data-saved-list]")?.closest(".hidden")).not.toBeNull();
    await press("Undo", dialog);
    await within(dialog).findByText(words("“First sweep” is back on Harbor."));
    expect(drive.states("harbor")).toHaveProperty(PATH);
    // It is read on meanwhile.
    expect(beside).toBeInTheDocument();
    await press(leave, dialog);
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    if (leave !== "Close") await over("“At sunrise” is restored beside.");
  });

  it("is said over the window where every panel's list was closed with another state open", async () => {
    draw(birds(2, 1, 8));
    await save("harbor", "0650", "At-sunrise");
    await save("harbor", "0712", "First-sweep");
    render(<Toaster />);
    resetA2uiAppForTest(store.transport);
    startA2uiSurfaces();
    const dialog = await everyPanel();
    await waitFor(() => expect(rows()).toHaveLength(2));
    const letGo = hold("files.delete");
    await more("First sweep");
    await press("Delete", item("First sweep"));
    await act(async () => fireEvent.click(row("At sunrise")));
    await within(dialog).findByRole("button", { name: "Restore beside" });
    await closeDialog();
    await letGo();
    await undoOver();
  });

  it("is said over the window and named, where the panel was dismissed", async () => {
    await begin();
    const letGo = hold("files.delete");
    await more("First sweep");
    await press("Delete", item("First sweep"));
    await press("Dismiss surface");
    const panel = await over("Kept on this device for up to 30 days");
    await letGo();
    // Two ways back, and each says of what.
    expect(panel).not.toHaveTextContent("First sweep");
    await undoOver();
    expect(store.agent.peek(BIRDS_ID)).toBeNull();
  });

  it("is said over the window where another view took the panel's place", async () => {
    const { leave } = await begin();
    const letGo = hold("files.delete");
    await more("First sweep");
    await press("Delete", item("First sweep"));
    act(leave);
    await waitFor(() => expect(rows()).toEqual([]));
    await letGo();
    await undoOver();
  });

  it("is said in the bar where only the list was closed, also that it was not done, or is asked first", async () => {
    await begin();
    let letGo = hold("files.history");
    drive.setOffline(true);
    await more("First sweep");
    drive.setState("offline");
    await press("Delete", item("First sweep"));
    await press(/^Saved states/);
    await letGo();
    expect(
      await said(words("“First sweep” was not deleted. The drive cannot be reached right now.")),
    ).toBeVisible();

    drive.setOffline(false);
    drive.setState("current");
    await press(/^Saved states/);
    await listed(5);
    drive.setDomains([{ ...HARBOR, readers: ["Wren", "Teal"] }]);
    letGo = hold("accounts.domains");
    await more("First sweep");
    await press("Delete", item("First sweep"));
    await press(/^Saved states/);
    await letGo();
    expect(
      await said(
        words("“First sweep” was not deleted: keeper asks first now, for others may read Harbor."),
      ),
    ).toBeVisible();
    expect(Object.keys(drive.states("harbor"))).toHaveLength(3);
  });
});

describe("a restore that is refused after its state was closed", () => {
  it("is said over the window, by the state's name", async () => {
    await begin();
    await act(async () => fireEvent.click(row("First sweep")));
    const { call } = store.transport;
    let refuse = () => {};
    store.transport.call = (async (operation: string, input: unknown) => {
      if (operation === "a2ui.surface_restore") {
        await new Promise<void>((resolve) => {
          refuse = resolve;
        });
        throw { code: "CONFLICT", reason: "a2ui_surface_limit", message: "", retryable: false };
      }
      return (call as (operation: string, input: unknown) => Promise<unknown>)(operation, input);
    }) as never;
    await press("Restore beside");
    await press("Saved states", document.querySelector("[data-saved-state]") as HTMLElement);
    await act(async () => refuse());
    await over("“First sweep” was not restored. As many agent surfaces are open as keeper holds.");
  });
});

describe("a list that is slow to be read again", () => {
  it("holds up neither the sentence nor Undo nor the next act", async () => {
    await begin();
    const letGo = hold("files.ls");
    await more("First sweep");
    await press("Delete", item("First sweep"));
    expect(await said(words("“First sweep” is deleted from Harbor."))).toBeVisible();
    expect(rows()).toHaveLength(4);
    expect(row("At sunrise")).toHaveFocus();
    expect(rests(button("Undo"))).toBe(false);
    await more("At sunrise");
    expect(rests(button("Delete", item("At sunrise")))).toBe(false);
    await press("Undo");
    expect(await said(words("“First sweep” is back on Harbor."))).toBeVisible();
    await letGo();
    await listed(5);
    expect(row("First sweep")).toBeVisible();
  });

  it("nor does the end of an act close what is open under another row by now", async () => {
    await begin();
    const letGo = hold("files.delete");
    await more("First sweep");
    await press("Delete", item("First sweep"));
    await more("After the mist");
    await letGo();
    expect(await said(words("“First sweep” is deleted from Harbor."))).toBeVisible();
    expect(button("Rename…", item("After the mist"))).toBeVisible();
  });

  it("nor does a question take the focus from a person who types elsewhere by now", async () => {
    await begin();
    drive.setDomains([{ ...HARBOR, readers: ["Wren", "Teal"] }]);
    const letGo = hold("accounts.domains");
    await more("First sweep");
    await press("Delete", item("First sweep"));
    const field = screen.getByLabelText("Field note");
    act(() => field.focus());
    await letGo();
    expect(await within(item("First sweep")).findByRole("group")).toBeVisible();
    expect(field).toHaveFocus();
  });
});

describe("a deleted state that is there again", () => {
  const id = () => row("First sweep").dataset.savedRow?.split(":").pop() ?? "";
  /** The person, or another device, brings it back; nobody here hears of it. */
  const reverse = async (entry: string) => {
    const { client } = drive;
    const target = { server: MEMORY_SERVER, domain: "harbor" };
    const { events } = await client.call("files.history", {
      target,
      entity: entry,
      after: "0",
      limit: 100,
    });
    const last = events[events.length - 1] as { event: { id: string } };
    await client.call("files.reverse", { target, event_id: last.event.id });
  };

  it("is shown by the next reading, once one was without it", async () => {
    await begin();
    const entry = id();
    await more("First sweep");
    await press("Delete", item("First sweep"));
    await listed(4);
    await reverse(entry);
    await press(/^More for/, item("After the mist"));
    await press("Delete", item("After the mist"));
    await said(words("“After the mist” is deleted from Harbor."));
    await waitFor(() => expect(row("First sweep")).toBeVisible());
    expect(count()).toBe("Saved states 4");
    await listed(4);
  });

  it("is shown where nobody can say whether Undo brought it back, and it did", async () => {
    await begin();
    const letGo = hold("files.ls");
    await more("First sweep");
    await press("Delete", item("First sweep"));
    await said(words("“First sweep” is deleted from Harbor."));
    expect(rows()).toHaveLength(4);
    drive.loseNextChange("cut");
    await press("Undo");
    // It waits for the listing too, to look whether it is there.
    drive.setOffline(false);
    await letGo();
    await listed(5);
    expect(row("First sweep")).toBeVisible();
  });
});

describe("two acts at once", () => {
  it("cannot be: while Undo runs nothing is deleted, and the next deletion has its own Undo", async () => {
    await begin();
    await more("First sweep");
    await press("Delete", item("First sweep"));
    await listed(4);
    const letGo = hold("files.reverse");
    await press("Undo");
    await more("At sunrise");
    const remove = button("Delete", item("At sunrise"));
    expect(rests(remove)).toBe(true);
    await act(async () => fireEvent.click(remove));
    await letGo();
    expect(await said(words("“First sweep” is back on Harbor."))).toBeVisible();
    await listed(5);
    await waitFor(() => expect(rests(button("Delete", item("At sunrise")))).toBe(false));
    await press("Delete", item("At sunrise"));
    expect(await said(words("“At sunrise” is deleted from Harbor."))).toBeVisible();
    await press("Undo");
    expect(await said(words("“At sunrise” is back on Harbor."))).toBeVisible();
    await listed(5);
  });

  it("cannot be: while a deletion runs the Undo before it rests, and its own can be pressed", async () => {
    await begin();
    await more("First sweep");
    await press("Delete", item("First sweep"));
    await listed(4);
    const letGo = hold("files.delete");
    await more("At sunrise");
    await press("Delete", item("At sunrise"));
    const undo = button("Undo");
    expect(rests(undo)).toBe(true);
    await act(async () => fireEvent.click(undo));
    await letGo();
    expect(await said(words("“At sunrise” is deleted from Harbor."))).toBeVisible();
    expect(rests(button("Undo"))).toBe(false);
    await press("Undo");
    expect(await said(words("“At sunrise” is back on Harbor."))).toBeVisible();
    // What the first press of the resting one asked for was never begun.
    expect(rows().map((one) => one.querySelector("bdi")?.textContent)).not.toContain("First sweep");
  });

  it("leaves the focus on the pressed button meanwhile, and with the person where they went", async () => {
    await begin();
    await press(/^More for/, rows()[3]?.closest("li") as HTMLElement);
    const its = rows()[3]?.closest("li") as HTMLElement;
    await press("Delete local copy…", its);
    const { call } = store.transport;
    let letGo = () => {};
    store.transport.call = (async (operation: string, input: unknown) => {
      if (operation === "a2ui.kept_remove") await new Promise<void>((go) => (letGo = go));
      return (call as (operation: string, input: unknown) => Promise<unknown>)(operation, input);
    }) as never;
    const remove = button("Delete", its);
    remove.focus();
    await act(async () => fireEvent.click(remove));
    expect(rests(remove)).toBe(true);
    expect(remove).toHaveFocus();
    expect(rests(button("Cancel", its))).toBe(true);
    const field = screen.getByLabelText("Field note");
    act(() => field.focus());
    await act(async () => letGo());
    await listed(4);
    expect(await said(words("“Saved by you” is deleted from this device."))).toBeVisible();
    expect(field).toHaveFocus();
  });
});

describe("who may delete, and what is asked before", () => {
  it("does not say why a kept state is not for the account in use to delete, nor to try again", async () => {
    draw(birds(2, 1, 8));
    store.setOwner("before");
    store.seedTyped(BIRDS_ID, { "/draft/note": NOTE }, "before");
    await keep("0700");
    store.setOwner("now");
    await strip();
    await press(/^Saved states/);
    await listed(1);
    const its = item("Saved by you");
    expect(its).not.toHaveTextContent("With what you typed");
    await press(/^More for/, its);
    await press("Delete local copy…", its);
    for (let twice = 0; twice < 2; twice += 1) {
      await press("Delete", its);
      const alert = await within(its).findByRole("alert");
      expect(alert).toHaveTextContent(
        "keeper could not delete it under the present sign-in. Nothing was deleted.",
      );
      expect(alert).not.toHaveTextContent(/else|another|typed|try again/i);
    }
    expect(store.saved.kept()).toHaveLength(1);
  });

  it("asks first where the own drive has other readers since the list was read, or nobody can say", async () => {
    await begin();
    drive.setDomains([{ ...HARBOR, readers: ["Wren", "Teal"] }]);
    await more("First sweep");
    await press("Delete", item("First sweep"));
    expect(within(item("First sweep")).getByRole("group")).toHaveAccessibleName(
      "Delete “First sweep” from Harbor?",
    );
    expect(Object.keys(drive.states("harbor"))).toHaveLength(3);
    await press("Cancel", item("First sweep"));
    drive.setDomains([HARBOR]);
    drive.setState("reading");
    await more("First sweep");
    await press("Delete", item("First sweep"));
    expect(within(item("First sweep")).getByRole("group")).toBeVisible();
    await press("Delete", item("First sweep"));
    expect(await said(words("“First sweep” is deleted from Harbor."))).toBeVisible();
    expect(Object.keys(drive.states("harbor"))).toHaveLength(2);
  });

  it("asks nothing where the drive cannot be reached", async () => {
    await begin();
    drive.setState("offline");
    drive.setOffline(true);
    await more("First sweep");
    await press("Delete", item("First sweep"));
    const alert = await within(item("First sweep")).findByRole("alert");
    expect(alert).toHaveTextContent("The drive cannot be reached right now. Nothing was deleted.");
  });

  it("keeps Undo while another file has the name, and brings it back once that is gone", async () => {
    await begin();
    const path = `${FOLDER}/2026-06-18-0712-First-sweep.panel.json`;
    const text = drive.states("harbor")[path];
    await more("First sweep");
    await press("Delete", item("First sweep"));
    await listed(4);
    const theirs = drive.write("harbor", path, "{}");
    await press("Undo");
    expect(
      await said(words("Another file has the name of “First sweep” now, so it cannot come back.")),
    ).toBeVisible();
    act(() => drive.change("harbor", theirs, null));
    await press("Undo");
    expect(await said(words("“First sweep” is back on Harbor."))).toBeVisible();
    expect(drive.states("harbor")[path]).toBe(text);
  });
});

describe("what is compared, and what is not fetched for it", () => {
  it("a file larger than a saved state may be is not", async () => {
    draw(birds(2, 1, 8));
    await save("harbor", "0650", "At-sunrise");
    const huge = drive.write(
      "harbor",
      `${FOLDER}/2026-06-18-0700-Huge.panel.json`,
      `{"state":"${"x".repeat(2_097_152)}"}`,
    );
    await strip();
    await press(/^Saved states/);
    await listed(2);
    expect(told()[0]).toBe("Huge: Comparison unavailable");
    await act(async () => fireEvent.click(row("Huge")));
    expect(await said(/Couldn’t open this saved state/)).toBeVisible();
    expect(shell.read).not.toContain(huge);
  });

  it("what is on this device is, however long a drive takes", async () => {
    draw(birds(2, 1, 8));
    await save("harbor", "0650", "At-sunrise");
    await save("harbor", "0700", "First-sweep");
    await keep("0705");
    await keep("0706");
    await strip();
    const read = shell.drive?.filesReadonlyText;
    if (shell.drive === null || read === undefined) throw new Error("no drive");
    forgetMarksForTest();
    forgetComparedForTest();
    let letGo = () => {};
    const until = new Promise<void>((resolve) => (letGo = resolve));
    shell.drive = {
      ...shell.drive,
      filesReadonlyText: async (...at) => {
        await until;
        return read(...at);
      },
    };
    await press(/^Saved states/);
    await waitFor(() => expect(told()).toContain("Saved by you: No values changed"));
    expect(document.body).toHaveTextContent("Comparing…");
    await act(async () => letGo());
    await listed(4);
  });
});

describe("where the person is in the list", () => {
  it("outlives an open state", async () => {
    await begin();
    const box = document.querySelector<HTMLElement>("[data-saved-list]") as HTMLElement;
    vi.spyOn(box, "scrollHeight", "get").mockReturnValue(900);
    vi.spyOn(box, "clientHeight", "get").mockReturnValue(300);
    box.style.overflowY = "auto";
    box.scrollTop = 240;
    // The row is in sight as it is.
    box.getBoundingClientRect = () => new DOMRect(0, 0, 400, 300);
    row("First sweep").getBoundingClientRect = () => new DOMRect(0, 120, 400, 50);
    await act(async () => fireEvent.click(row("First sweep")));
    // A browser forgets it with what is hidden.
    box.scrollTop = 0;
    await press("Saved states", document.querySelector("[data-saved-state]") as HTMLElement);
    expect(box.scrollTop).toBe(240);
    expect(row("First sweep")).toHaveFocus();
  });
});

describe("every panel's list", () => {
  const open = async () => {
    await act(async () => savedStatesCommand());
    return screen.findByRole("dialog", { name: "Saved states of agent surfaces" });
  };
  const close = async () => {
    await act(async () => fireEvent.click(screen.getByRole("button", { name: "Close" })));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  };

  it("compares nothing and reads no file, and deletes with Undo in the dialog", async () => {
    draw(birds(2, 1, 8));
    await save("harbor", "0650", "At-sunrise");
    await save("harbor", "0700", "First-sweep");
    resetA2uiAppForTest(store.transport);
    startA2uiSurfaces();
    const dialog = await open();
    await waitFor(() => expect(rows()).toHaveLength(2));
    expect(row("First sweep")).toHaveTextContent("Dawn bird count");
    expect(dialog).not.toHaveTextContent(/Compar|changed|First saved/);
    expect(shell.read).toEqual([]);
    await more("First sweep");
    fireEvent.keyDown(document.activeElement as Element, { key: "Escape" });
    // What was open under the row, and not the dialog.
    expect(screen.getByRole("dialog")).toBeInTheDocument();
    expect(document.querySelector("[data-saved-part]")).toBeNull();
    await more("First sweep");
    await press("Delete", item("First sweep"));
    await waitFor(() => expect(rows()).toHaveLength(1));
    await press("Undo", dialog);
    await waitFor(() => expect(rows()).toHaveLength(2));
    await close();
  });

  it("does not have what the person deletes there told as a state that keeper let go", async () => {
    draw(birds(2, 1, 8));
    await keep("0650");
    await keep("0700");
    await strip();
    const dialog = await open();
    await waitFor(() => expect(rows()).toHaveLength(2));
    const its = rows()[1]?.closest("li") as HTMLElement;
    await press(/^More for/, its);
    await press("Delete local copy…", its);
    await press("Delete", its);
    await within(dialog).findByText(words("“Saved by you” is deleted from this device."));
    await close();
    await press("Dismiss surface");
    expect(await said("Kept on this device for up to 30 days")).toBeInTheDocument();
    expect(document.body).not.toHaveTextContent(/no longer kept/);
  });

  it("ends with the panels that can neither be shown nor kept, deleted after a question", async () => {
    store.saved.leave({
      surface_id: "tides",
      title: "Tide \u202etable",
      bytes: 36_000_000,
      why: "too_large",
    });
    store.saved.leave({ surface_id: "nameless", bytes: 900, why: "not_written" });
    resetA2uiAppForTest(store.transport);
    startA2uiSurfaces();
    const dialog = await open();
    const group = await within(dialog).findByRole("region", { name: /^Cannot be opened/ });
    expect(group).toHaveTextContent(/keeper can neither show these nor keep their last state/);
    const [tides, nameless] = within(group).getAllByRole("listitem");
    expect(tides).toHaveTextContent(/Tide table.*Too large to keep/);
    expect(nameless).toHaveTextContent(/A panel without a name.*Couldn’t be written/);
    await press("Delete Tide table…", group);
    expect(group).toHaveTextContent(
      /not sent goes too\. A newer keeper, or a start with more room, might still show or keep it/,
    );
    expect(within(group).getByRole("button", { name: "Cancel" })).toHaveFocus();
    expect((await store.transport.call("a2ui.kept_list", {})).left).toHaveLength(2);
    await press("Delete", group);
    expect(await said(words("“Tide table” is deleted from this device."))).toBeVisible();
    const { left } = await store.transport.call("a2ui.kept_list", {});
    expect(left.map(({ surface_id: id }) => id)).toEqual(["nameless"]);
    await close();
  });
});

describe("what stays out of sight", () => {
  it("puts no name, title or value into a log, a cookie or this window's memory", async () => {
    await begin();
    drive.loseNextChange("cut");
    await more("First sweep");
    await press("Rename…", item("First sweep"));
    const field = within(item("First sweep")).getByLabelText("New name");
    fireEvent.change(field, { target: { value: "Heron morning" } });
    await act(async () => fireEvent.submit(field.closest("form") as HTMLElement));
    await said(/does not know whether “First sweep” was renamed/);
    await more("At sunrise");
    await press("Delete", item("At sunrise"));
    await said(/Nothing was deleted/);
    expect(shell.reported.length).toBeGreaterThan(0);
    const kept = [
      ...shell.reported,
      decodeURIComponent(readCookies()),
      JSON.stringify(window.localStorage ?? {}),
      JSON.stringify(window.history.state),
      window.location.href,
    ];
    for (const one of kept)
      expect(one).not.toMatch(/dawn.bird.count(?!")|sweep|sunrise|heron|egret/i);
  });
});
