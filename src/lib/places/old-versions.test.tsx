/**
 * Old versions on the map (graph-modules E09 S5, D-97) against a stand-in that answers as keeper-hq does
 * (`dev/old-versions-fixture.ts`): whose setting a drive goes by, what may go, who changes it, and the one
 * act nothing undoes, which is asked once and started at most once.
 */
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import axe from "axe-core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useStore } from "zustand";
import type { PlaceSetting, PlaceVm } from "@/components/graph-journey/places/contract";
import { NodeOpen, openerFor } from "@/lib/contributions/node-open";
import type { NodeSlotProps } from "@/lib/contributions/nodes";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import type { OldVersionsKeepVm } from "@/lib/ipc/gen/OldVersionsKeepVm";
import { RIPE_MS } from "@/lib/stores/proposed-drafts";
import {
  DAY_MS,
  type FakeDrive,
  type Old,
  oldVersionsFake,
} from "../../../dev/old-versions-fixture";
import { VERSIONS_SIGN } from "./later";
import { areOpen, offerSettings, settingsStore, useSettingsHere } from "./module-settings";
import { MediaPlace, pageOf, VERSIONS_EVERY_MS, VersionsPlace, versionsVm } from "./old-versions";
import {
  GREW_SENTENCE,
  KEEP_LABEL,
  LISTED,
  MORE_LABEL,
  MOVED_SENTENCE,
  NOT_HEARD,
  NOTHING_DUE,
  questionOf,
  REMOVE_LABEL,
  SETTLES_EVERY_MS,
  START_AWAY,
  START_FORBIDDEN,
  START_UNANSWERED,
  STARTED_BEFORE,
  STARTED_SENTENCE,
  SWEPT_EVERY_MS,
  SWEPT_SENTENCE,
  TRY_LABEL,
  UNSETTLED,
} from "./old-versions-open";
import {
  dayOf,
  NO_VERSIONS,
  readVersions,
  SERVER_OLDER,
  SETTING_AWAY,
  VERSIONS_AWAY,
  versionsStore,
} from "./old-versions-read";
import { MediaSettings, VERSIONS_LINK } from "./old-versions-settings";
import { drawnStore, publishedStore, showingStore } from "./published";
import { KEPT_FOR_EVER, THE_ORGANISATIONS, THIS_DRIVES_OWN } from "./setting-layer";

const device = vi.hoisted(() => ({ oldVersionsSetting: vi.fn(), oldVersionsKeep: vi.fn() }));
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  ...device,
}));
vi.mock("@/lib/crash-report", () => ({ reportFrontendError: vi.fn() }));

const SERVER = "https://hq.example";
/** The server's time, months from this device's: nothing here may be counted by the other one. */
const NOW = Date.UTC(2031, 4, 20, 12);
const MEDIA_90: OldVersionsKeepVm = { keepDays: 90, scope: "media" };

const old = (entry: string, more: Partial<Old> = {}): Old => ({
  entry_id: entry,
  revision: "1",
  path: `media/recordings/${entry}.mp4`,
  size: 1_000_000,
  replaced_at_ms: NOW - 100 * DAY_MS,
  ...more,
});
const drive = (domain: string, more: Partial<FakeDrive> = {}): FakeDrive => ({
  domain,
  displayName: domain,
  own: null,
  versions: [],
  owner: true,
  ...more,
});

type Fake = ReturnType<typeof oldVersionsFake>;
let calls: { operation: string; input: Record<string, unknown> }[];

/** Answers for the drives of every one of `fakes`, each with its own organisation. */
function serve(...fakes: Fake[]) {
  const all = fakes.flatMap((fake) => fake.settings(null).map(({ domain }) => ({ domain, fake })));
  const of = (domain: string) => all.find((one) => one.domain === domain)?.fake;
  const call = async (operation: string, input: Record<string, unknown>) => {
    calls.push({ operation, input });
    if (operation === "app.domains") {
      return { domains: all.map(({ domain }) => ({ domain, server: SERVER })) };
    }
    const { domain } = input.target as { domain: string };
    return of(domain)?.call(operation, input);
  };
  resetCoreClientForTest({
    call,
    watch: () => ({ started: Promise.resolve(), stop() {} }),
    describe: () => Promise.reject(new Error("not in this test")),
  } as unknown as CoreClient);
  device.oldVersionsSetting.mockImplementation(async (domain: string | null) =>
    fakes.flatMap((fake) => fake.settings(domain)),
  );
  device.oldVersionsKeep.mockImplementation(async (domain, was, keep) =>
    of(domain)?.keep(domain, was, keep),
  );
}
const asked = (operation: string) => calls.filter((one) => one.operation === operation);
const started = () => asked("files.start_removal");

const DUE = 3;
const FOLDERS = [
  { path: "files/code", keep_days: 7 },
  { path: "files/google", keep_days: null },
];
/** Three versions that are due, 6.5 MB together, and one that waits for 12 days more. */
const theirs = () => [
  old("walk", { size: 1_500_000 }),
  old("pier", { size: 4_000_000 }),
  old("storm", { size: 1_000_000 }),
  old("tide", { size: 9_000_000, revision: "3", replaced_at_ms: NOW - 78 * DAY_MS }),
];
const alpha = (more: Partial<FakeDrive> = {}) =>
  drive("alpha", { own: MEDIA_90, versions: theirs(), ...more });

beforeEach(() => {
  // Only what the clock says: an answer has to be meant for the question it stands under.
  vi.useFakeTimers({ toFake: ["Date"] });
  calls = [];
  drawnStore.setState({ drawn: true });
  showingStore.setState({ ids: [] });
  versionsStore.setState(NO_VERSIONS, true);
});
afterEach(() => {
  cleanup();
  offerSettings([]);
  resetCoreClientForTest();
  vi.clearAllMocks();
  vi.useRealTimers();
});

// ── The page ─────────────────────────────────────────────────────────────────────────────────

const onClose = vi.fn();
async function openPage(domain = "alpha") {
  // As the press loads it.
  await openerFor("versions");
  render(<NodeOpen opened={pageOf(domain)} onClose={onClose} />);
  const page = await screen.findByRole("dialog", { name: `Old versions in ${domain}` });
  await waitFor(() => expect(within(page).queryByText(/Asking the server what/)).toBeNull());
  return page;
}
const page = () => screen.getByRole("dialog");
const button = (name: string | RegExp) => within(page()).queryByRole("button", { name });
const press = (name: string | RegExp) => fireEvent.click(button(name) as HTMLElement);
const setting = () => within(page()).getByRole("region", { name: "The setting" });
const rows = (of: string) =>
  within(within(page()).getByRole("region", { name: of })).getAllByRole("listitem");
const question = () => within(page()).queryByRole("group", { name: REMOVE_LABEL });
/** The press of the button, until the question stands there. */
const ask = async () => {
  press(REMOVE_LABEL);
  await waitFor(() => expect(question()).not.toBeNull());
};
/** An answer to the question that came up a while ago. */
const answer = (name: string) => {
  vi.setSystemTime(Date.now() + RIPE_MS);
  press(name);
};
const moreDays = (days: number): OldVersionsKeepVm => ({ keepDays: days, scope: "media" });
/** One more, due by 180 days too. */
const quay = () => old("quay", { size: 2_000_000, replaced_at_ms: NOW - 200 * DAY_MS });
/** What looks by itself every `ms` now. */
const lookers = (every: { mock: { calls: unknown[][] } }, ms: number) =>
  every.mock.calls.filter(([, each]) => each === ms).map(([look]) => look as () => void);
const lookNow = async (looks: (() => void)[]) => {
  const before = asked("files.old_versions").length;
  await act(async () => looks[looks.length - 1]());
  await waitFor(() => expect(asked("files.old_versions").length).toBeGreaterThan(before));
};
/** What the page says of an act. */
const said = (sentence: string) => within(page()).findByText(sentence);

describe("whose setting it is (E09-REQ-22)", () => {
  it("names three layers: the drive's own, the organisation's, and none, which keeps for ever", async () => {
    const organisation = oldVersionsFake({
      now: NOW,
      general: { keepDays: 180, scope: "all" },
      drives: [alpha(), drive("beta")],
    });
    serve(organisation, oldVersionsFake({ now: NOW, drives: [drive("gamma")] }));
    await openPage("alpha");
    expect(setting()).toHaveTextContent(`90 days, audio and video: ${THIS_DRIVES_OWN} setting.`);
    cleanup();
    await openPage("beta");
    expect(setting()).toHaveTextContent(`180 days, every file: ${THE_ORGANISATIONS} setting.`);
    cleanup();
    await openPage("gamma");
    expect(setting().textContent?.toLowerCase()).toContain(KEPT_FOR_EVER);
    expect(setting()).toHaveTextContent("keeper suggests 90 days, audio and video.");
    expect(within(setting()).getByRole("radio", { name: "For ever" })).toBeChecked();
    expect(button(REMOVE_LABEL)).toBeNull();
  });

  it("shows the days of the folders a connection brings its files into", async () => {
    serve(oldVersionsFake({ now: NOW, drives: [alpha({ folders: FOLDERS })] }));
    await openPage();
    const folders = within(setting()).getByRole("list", { name: "Folders with days of their own" });
    expect(
      within(folders)
        .getAllByRole("listitem")
        .map((one) => one.textContent),
    ).toEqual(["files/code: 7 days", "files/google: as the rest of the drive"]);
    expect(setting()).toHaveTextContent("only for what its connection brought there");
  });

  it("writes the drive's own document when its owner changes it, and lists anew", async () => {
    const fake = oldVersionsFake({ now: NOW, general: MEDIA_90, drives: [alpha({ own: null })] });
    serve(fake);
    await openPage();
    fireEvent.click(within(setting()).getByRole("radio", { name: "365 days" }));
    await waitFor(() => expect(setting()).toHaveTextContent(`365 days, audio and video`));
    expect(device.oldVersionsKeep).toHaveBeenCalledExactlyOnceWith("alpha", MEDIA_90, {
      keepDays: 365,
      scope: "media",
    });
    expect(setting()).toHaveTextContent(THIS_DRIVES_OWN);
    expect(button(REMOVE_LABEL)).toBeNull();
    expect(await said(NOTHING_DUE)).toBeInTheDocument();
    fireEvent.click(within(setting()).getByRole("radio", { name: "Every file" }));
    await waitFor(() => expect(setting()).toHaveTextContent("365 days, every file"));
    expect(fake.drive("alpha").own).toEqual({ keepDays: 365, scope: "all" });
    expect(started()).toEqual([]);
  });

  it("shows a member who is no owner the setting with no control, and one sentence says who may", async () => {
    const drives = [
      alpha({ owner: false, refused: true }),
      drive("everyone", { own: MEDIA_90, versions: theirs(), owner: null }),
    ];
    serve(oldVersionsFake({ now: NOW, drives }));
    await openPage();
    expect(setting()).toHaveTextContent("90 days, audio and video");
    expect(within(page()).queryByRole("radio")).toBeNull();
    expect(button(REMOVE_LABEL)).toBeNull();
    expect(page().querySelectorAll("[data-who-may]")).toHaveLength(1);
    expect(setting()).toHaveTextContent("Only an owner of this drive changes this");
    // The list is theirs to read, and they may have been made an owner since.
    expect(rows("Due now, the largest first")).toHaveLength(DUE);
    press(TRY_LABEL);
    expect(within(setting()).getAllByRole("radio").length).toBeGreaterThan(0);
    cleanup();

    await openPage("everyone");
    expect(within(page()).queryByRole("radio")).toBeNull();
    expect(button(REMOVE_LABEL)).toBeNull();
    expect(button(TRY_LABEL)).toBeNull();
    expect(setting()).toHaveTextContent("Only the operator of your keeper server");
  });

  it("says that a server from before the question keeps for ever, and that is no error", async () => {
    serve(oldVersionsFake({ now: NOW, drives: [alpha({ known: false })] }));
    await openPage();
    expect(setting()).toHaveTextContent(SERVER_OLDER);
    expect(setting()).toHaveTextContent("kept for ever there");
    expect(within(page()).queryByRole("alert")).toBeNull();
    expect(within(page()).queryByRole("radio")).toBeNull();
    expect(button(REMOVE_LABEL)).toBeNull();
  });

  it("does not take a setting it cannot know for none", async () => {
    const fake = oldVersionsFake({ now: NOW, drives: [alpha({ notHere: true })] });
    fake.setAway(true);
    serve(fake);
    await openPage();
    expect(setting()).toHaveTextContent(SETTING_AWAY);
    expect(setting()).toHaveTextContent("not on this device yet");
    expect(setting()).not.toHaveTextContent("nobody set anything");
    expect(within(page()).queryByRole("radio")).toBeNull();
    // The server knows it.
    fake.setAway(false);
    press("Try again");
    await waitFor(() => expect(setting()).toHaveTextContent("90 days, audio and video"));
    expect(setting()).not.toHaveTextContent(SETTING_AWAY);
  });

  it("names no folder's days where everything is kept for ever", async () => {
    serve(oldVersionsFake({ now: NOW, drives: [alpha({ own: moreDays(0), folders: FOLDERS })] }));
    await openPage();
    expect(setting()).toHaveTextContent(`Kept for ever: ${THIS_DRIVES_OWN} setting.`);
    expect(setting()).not.toHaveTextContent("files/code");
    expect(setting()).not.toHaveTextContent("The days run from");
  });

  it("starts nothing while their own change is on its way, and looks until it is there", async () => {
    const fake = oldVersionsFake({ now: NOW, drives: [alpha({ onItsWay: moreDays(365) })] });
    serve(fake);
    const every = vi.spyOn(globalThis, "setInterval");
    await openPage();
    // The server lists by the days before it still.
    expect(setting()).toHaveTextContent("90 days, audio and video");
    expect(within(setting()).getByRole("radio", { name: "365 days" })).toBeChecked();
    expect(page()).toHaveTextContent(UNSETTLED);
    expect(button(REMOVE_LABEL)).toBeNull();
    Object.assign(fake.drive("alpha"), { own: moreDays(365), onItsWay: null });
    await lookNow(lookers(every, SETTLES_EVERY_MS));
    expect(await said(NOTHING_DUE)).toBeInTheDocument();
    expect(setting()).toHaveTextContent("365 days, audio and video");
    expect(page()).not.toHaveTextContent(UNSETTLED);
    expect(started()).toEqual([]);
    every.mockRestore();
  });

  it("says once who may, when a change is refused", async () => {
    serve(oldVersionsFake({ now: NOW, drives: [alpha({ owner: false })] }));
    await openPage();
    fireEvent.click(within(setting()).getByRole("radio", { name: "365 days" }));
    await waitFor(() => expect(within(page()).queryByRole("radio")).toBeNull());
    expect(within(page()).getAllByText(/Only an owner of this drive/)).toHaveLength(1);
  });

  it("removes nothing by a setting that cannot be followed, and says so", async () => {
    serve(oldVersionsFake({ now: NOW, drives: [alpha({ broken: true })] }));
    await openPage();
    expect(setting()).toHaveTextContent("cannot be followed now. Nothing is removed");
    expect(button(REMOVE_LABEL)).toBeNull();
  });
});

describe("what may go (E09-REQ-22)", () => {
  it("says the numbers first and lists each with its file, date and size, the largest first", async () => {
    serve(oldVersionsFake({ now: NOW, drives: [alpha()] }));
    await openPage();
    const figures = [...page().querySelectorAll("dl > div")].map((one) => one.textContent);
    expect(figures[0]).toMatch(/^Due now36.5 MB/);
    expect(figures[1]).toMatch(/^Waiting19.0 MB/);
    const [first] = page().querySelectorAll("dl, h3, ol, button:not([aria-label])");
    expect(first.tagName).toBe("DL");
    const due = rows("Due now, the largest first").map((one) => one.textContent);
    const day = dayOf(NOW - 100 * DAY_MS);
    expect(due).toEqual([
      `pier.mp4media/recordings · replaced ${day}4.0 MB`,
      `walk.mp4media/recordings · replaced ${day}1.5 MB`,
      `storm.mp4media/recordings · replaced ${day}1.0 MB`,
    ]);
    // By the time the server gave with it, not by this device's clock.
    const at = dayOf(NOW + 12 * DAY_MS);
    expect(rows("Waiting for their days")[0]).toHaveTextContent(`due in 12 days, on ${at}`);
    expect(page()).toHaveTextContent("listed for all its days before it may go");
  });

  it("shows more when asked, each version once", async () => {
    const versions = Array.from({ length: LISTED + 7 }, (_, n) =>
      old(`film-${n}`, { size: 1_000_000 - n }),
    );
    serve(oldVersionsFake({ now: NOW, drives: [alpha({ versions })] }));
    await openPage();
    expect(rows("Due now, the largest first")).toHaveLength(LISTED);
    press(MORE_LABEL);
    await waitFor(() => expect(rows("Due now, the largest first")).toHaveLength(LISTED + 7));
    expect(button(MORE_LABEL)).toBeNull();
  });

  it("says that the server is away, with what this device knows of the setting", async () => {
    const fake = oldVersionsFake({ now: NOW, drives: [alpha()] });
    fake.setAway(true);
    serve(fake);
    await openPage();
    expect(within(page()).getByRole("alert")).toHaveTextContent(VERSIONS_AWAY);
    expect(setting()).toHaveTextContent("90 days, audio and video");
    expect(button(REMOVE_LABEL)).toBeNull();
    fake.setAway(false);
    press("Try again");
    await waitFor(() => expect(button(REMOVE_LABEL)).not.toBeNull());
  });
});

describe("the start (E09-REQ-14)", () => {
  it("is asked once in full words, sent once, and not offered again", async () => {
    const fake = oldVersionsFake({ now: NOW, drives: [alpha({ folders: FOLDERS })] });
    serve(fake);
    await openPage();
    // The last thing of the page, but for the frame's own way back.
    const all = within(page()).getAllByRole("button");
    expect(all[all.length - 2]).toHaveTextContent(REMOVE_LABEL);
    await ask();
    expect(started()).toEqual([]);
    expect(question()).toHaveFocus();
    expect(question()).toHaveTextContent(
      "Remove 3 old versions, 6.5 MB, from this drive? They cannot be brought back in keeper. Named versions stay.",
    );
    expect(question()).toHaveTextContent(
      "The setting: 90 days, audio and video; files/code: 7 days; files/google: as the rest of the drive.",
    );
    expect(button(REMOVE_LABEL)).toBeNull();
    answer("Remove 3 old versions");
    press("Starting…");
    expect(await said(STARTED_SENTENCE)).toBeInTheDocument();
    expect(started()).toHaveLength(1);
    expect(started()[0].input).toEqual({
      target: { server: SERVER, domain: "alpha" },
      setting: { keep_days: 90, scope: "media", folders: FOLDERS },
    });
    expect(question()).toBeNull();
    expect(button(REMOVE_LABEL)).toBeNull();
    expect(page()).toHaveTextContent("Keep old versions for ever to stop it.");

    // Opened anew once the server swept: nothing is due.
    fake.sweep();
    cleanup();
    await openPage();
    expect(page().querySelector("dl > div")?.textContent).toMatch(/^Due now00 bytes/);
    expect(started()).toHaveLength(1);
  });

  it("says on the open page once the server swept, and leaves the list alone until then", async () => {
    const fake = oldVersionsFake({ now: NOW, drives: [alpha()] });
    serve(fake);
    const every = vi.spyOn(globalThis, "setInterval");
    const looks = () => lookers(every, SWEPT_EVERY_MS);
    await openPage();
    expect(looks()).toEqual([]);
    await ask();
    answer("Remove 3 old versions");
    await said(STARTED_SENTENCE);
    // The look starts in the effect after the sentence is on the page.
    await waitFor(() => expect(looks()).toHaveLength(1));
    await lookNow(looks());
    expect(page()).toHaveTextContent(STARTED_SENTENCE);
    expect(rows("Due now, the largest first")).toHaveLength(DUE);
    fake.sweep();
    await lookNow(looks());
    expect(await said(SWEPT_SENTENCE)).toBeInTheDocument();
    expect(page()).not.toHaveTextContent(STARTED_SENTENCE);
    expect(page().querySelector("dl > div")?.textContent).toMatch(/^Due now00 bytes/);
    // It is done: nothing looks any more, and nothing was started again.
    expect(looks()).toHaveLength(1);
    expect(started()).toHaveLength(1);
    every.mockRestore();
  });

  it("asks nothing when somebody else started it before the press", async () => {
    const fake = oldVersionsFake({ now: NOW, drives: [alpha()] });
    serve(fake);
    await openPage();
    fake.drive("alpha").started = { keep_days: 90, scope: "media" };
    press(REMOVE_LABEL);
    expect(await said(STARTED_BEFORE)).toBeInTheDocument();
    expect(question()).toBeNull();
    expect(button(REMOVE_LABEL)).toBeNull();
    expect(started()).toEqual([]);
  });

  it("starts nothing when the question is taken back, by its button or by Escape", async () => {
    serve(oldVersionsFake({ now: NOW, drives: [alpha()] }));
    await openPage();
    for (const back of [
      () => press(KEEP_LABEL),
      () => fireEvent.keyDown(question() as HTMLElement, { key: "Escape" }),
    ]) {
      press(REMOVE_LABEL);
      await waitFor(() => expect(question()).not.toBeNull());
      back();
      expect(question()).toBeNull();
      await waitFor(() => expect(button(REMOVE_LABEL)).toHaveFocus());
    }
    expect(onClose).not.toHaveBeenCalled();
    expect(started()).toEqual([]);
  });

  it("takes no second of two quick clicks for the answer", async () => {
    serve(oldVersionsFake({ now: NOW, drives: [alpha()] }));
    await openPage();
    await ask();
    // It stands where the button stood that was pressed.
    press("Remove 3 old versions");
    expect(button("Remove 3 old versions")).toBeEnabled();
    expect(started()).toEqual([]);
    answer("Remove 3 old versions");
    await said(STARTED_SENTENCE);
    expect(started()).toHaveLength(1);
  });

  it("asks anew when more is due by the answer than the question said", async () => {
    const fake = oldVersionsFake({ now: NOW, drives: [alpha()] });
    serve(fake);
    await openPage();
    await ask();
    fake.drive("alpha").versions.push(quay());
    answer("Remove 3 old versions");
    expect(await said(GREW_SENTENCE)).toBeInTheDocument();
    expect(started()).toEqual([]);
    expect(question()).toHaveTextContent("Remove 4 old versions, 8.5 MB, from this drive?");
    await waitFor(() => expect(question()).toHaveFocus());
    // Nor is a quick click the answer to this one.
    press("Remove 4 old versions");
    expect(started()).toEqual([]);
    answer("Remove 4 old versions");
    await said(STARTED_SENTENCE);
    expect(started()).toHaveLength(1);
  });

  it("asks nothing when another device changed the days before the press, and shows the new list", async () => {
    const fake = oldVersionsFake({ now: NOW, drives: [alpha()] });
    serve(fake);
    await openPage();
    fake.drive("alpha").own = moreDays(30);
    press(REMOVE_LABEL);
    expect(await said(MOVED_SENTENCE)).toBeInTheDocument();
    expect(question()).toBeNull();
    // A stricter setting begins the days anew.
    expect(rows("Waiting for their days")).toHaveLength(DUE + 1);
    expect(setting()).toHaveTextContent("30 days, audio and video");
    expect(started()).toEqual([]);
  });

  it("starts nothing when the days changed under the question", async () => {
    const fake = oldVersionsFake({ now: NOW, drives: [alpha()] });
    serve(fake);
    await openPage();
    await ask();
    fake.drive("alpha").own = moreDays(180);
    answer("Remove 3 old versions");
    expect(await said(MOVED_SENTENCE)).toBeInTheDocument();
    expect(question()).toBeNull();
    expect(setting()).toHaveTextContent("180 days, audio and video");
    expect(started()).toEqual([]);

    // Nor when the list is read on meanwhile.
    cleanup();
    const long = Array.from({ length: LISTED + 7 }, (_, n) => old(`film-${n}`));
    const other = oldVersionsFake({ now: NOW, drives: [alpha({ versions: long })] });
    serve(other);
    await openPage();
    await ask();
    other.drive("alpha").own = moreDays(180);
    press(MORE_LABEL);
    expect(await said(MOVED_SENTENCE)).toBeInTheDocument();
    expect(question()).toBeNull();
    expect(started()).toEqual([]);
  });

  it("starts nothing when the days change as it is sent, and does not try again by itself", async () => {
    const versions = [...theirs(), quay()];
    const fake = oldVersionsFake({ now: NOW, drives: [alpha({ versions })] });
    serve(fake);
    await openPage();
    fake.beforeStart(() => {
      fake.drive("alpha").own = moreDays(180);
    });
    await ask();
    answer("Remove 4 old versions");
    expect(await said(MOVED_SENTENCE)).toBeInTheDocument();
    expect(fake.starts).toHaveLength(1);
    expect(fake.drive("alpha").started).toBeNull();
    expect(rows("Due now, the largest first")).toHaveLength(1);
    expect(question()).toBeNull();
    // The new list may be started, by another press and another question.
    expect(button(REMOVE_LABEL)).not.toBeNull();
    fake.sweep();
    expect(fake.removedAt("quay", "1")).toBeUndefined();
  });

  it("starts nothing when the server is not heard once more", async () => {
    const fake = oldVersionsFake({ now: NOW, drives: [alpha()] });
    serve(fake);
    await openPage();
    await ask();
    fake.setAway(true);
    answer("Remove 3 old versions");
    expect(await said(NOT_HEARD)).toBeInTheDocument();
    expect(question()).toBeNull();
    expect(started()).toEqual([]);
  });

  it("says that it was started when the start arrived and its answer did not", async () => {
    const fake = oldVersionsFake({ now: NOW, drives: [alpha()] });
    serve(fake);
    await openPage();
    await ask();
    fake.beforeStart(() => {
      fake.drive("alpha").started = { keep_days: 90, scope: "media" };
      throw { code: "UNAVAILABLE", reason: "unanswered", message: "", retryable: true };
    });
    answer("Remove 3 old versions");
    expect(await said(STARTED_SENTENCE)).toBeInTheDocument();
    expect(page()).not.toHaveTextContent(START_UNANSWERED);
  });

  it("says that it is for every drive where the list has several", async () => {
    const versions = [old("walk"), old("pier", { drive: "archive" })];
    serve(oldVersionsFake({ now: NOW, drives: [alpha({ versions })] }));
    await openPage();
    await ask();
    expect(question()).toHaveTextContent("The setting, for all drives of alpha: 90 days");
  });

  it("says why it was not started, and what nobody can say", async () => {
    const fake = oldVersionsFake({ now: NOW, drives: [alpha({ owner: false }), drive("beta")] });
    serve(fake);
    await openPage();
    const start = async () => {
      await ask();
      answer("Remove 3 old versions");
    };
    for (const [reason, sentence] of [
      ["offline", START_AWAY],
      ["unanswered", START_UNANSWERED],
    ]) {
      fake.beforeStart(() => {
        throw { code: "UNAVAILABLE", reason, message: reason, retryable: true };
      });
      await start();
      expect(await said(sentence)).toBeInTheDocument();
      fake.beforeStart(() => {});
    }
    // What the server said of them is said, and they are offered no more.
    await start();
    expect(await said(START_FORBIDDEN)).toBeInTheDocument();
    expect(button(REMOVE_LABEL)).toBeNull();
    expect(within(page()).queryByRole("radio")).toBeNull();
    expect(fake.drive("alpha").started).toBeNull();
  });

  it("drops the question when the setting is changed under it", async () => {
    serve(oldVersionsFake({ now: NOW, drives: [alpha()] }));
    await openPage();
    press(REMOVE_LABEL);
    await waitFor(() => expect(question()).not.toBeNull());
    fireEvent.click(within(setting()).getByRole("radio", { name: "30 days" }));
    expect(question()).toBeNull();
    await waitFor(() => expect(rows("Waiting for their days")).toHaveLength(DUE + 1));
    expect(started()).toEqual([]);
  });

  it("is reached and named for the keys and a screen reader, the question too", async () => {
    serve(oldVersionsFake({ now: NOW, drives: [alpha({ folders: FOLDERS })] }));
    await openPage();
    const wrong = async () =>
      (await axe.run(page(), { rules: { "color-contrast": { enabled: false } } })).violations.map(
        ({ id, nodes }) => `${id}: ${nodes[0].html}`,
      );
    expect(await wrong()).toEqual([]);
    // What scrolls is reached by the keys.
    expect(within(page()).getByRole("region", { name: "Old versions in alpha" }).tabIndex).toBe(0);
    press(REMOVE_LABEL);
    await waitFor(() => expect(question()).not.toBeNull());
    expect(await wrong()).toEqual([]);
  });

  it("counts one as one", () => {
    expect(questionOf({ due: { count: 1, bytes: 1 } })).toMatch(/^Remove 1 old version, 1 byte,/);
  });
});

// ── The stones ───────────────────────────────────────────────────────────────────────────────

const node = (domain: string, name: string) => ({
  domain,
  server: SERVER,
  node: `${domain}-${name}`,
});
const place = (id: string): PlaceVm | undefined =>
  publishedStore.getState().places.find((one) => one.id === id);
const NONE: NodeSlotProps["settings"] = [];

/** The two places, and the settings of `media` while they are open. */
function Stones({ media, settings = NONE }: { media: string[]; settings?: typeof NONE }) {
  const at = media.map((domain) => node(domain, "media"));
  const open = useStore(settingsStore, (s) => areOpen(s.media));
  useSettingsHere("media");
  return (
    <>
      <VersionsPlace at={[node("alpha", "versions")]} />
      <MediaPlace at={at} />
      {open && <MediaSettings module="media" space="stone" at={at} settings={settings} />}
    </>
  );
}
const settingRows = () => (settingsStore.getState().media as { settings: PlaceSetting[] }).settings;
const show = (...ids: string[]) => act(() => showingStore.setState({ ids }));

describe("on the map (E09-REQ-22)", () => {
  const fake = () =>
    oldVersionsFake({
      now: NOW,
      general: { keepDays: 180, scope: "all" },
      drives: [alpha(), drive("beta"), drive("gamma", { own: { keepDays: 0, scope: "media" } })],
    });

  it("asks no server before somebody looks, then says the numbers, the setting and whose it is", async () => {
    serve(fake());
    render(<Stones media={["alpha"]} />);
    await waitFor(() => expect(place("versions")?.face.rows).toHaveLength(3));
    expect(asked("files.old_versions")).toEqual([]);
    expect(place("versions")?.reading.unknown).toBe("yet");
    show("versions");
    await waitFor(() => expect(place("versions")?.reading.text).toBe("3 old versions due"));
    const { rows } = place("versions")?.face ?? { rows: [] };
    expect(rows.map(({ title, detail }) => [title, detail])).toEqual([
      ["alpha", `3 due, 6.5 MB · 90 days, audio and video, ${THIS_DRIVES_OWN}`],
      ["beta", `None due · 180 days, every file, ${THE_ORGANISATIONS}`],
      ["gamma", `Kept for ever, ${THIS_DRIVES_OWN}`],
    ]);
    expect(rows[0].target).toEqual({ to: "open", what: pageOf("alpha") });
    expect(place("versions")?.face.links.map(({ verb, title }) => `${verb} ${title}`)).toEqual([
      "Configures Recordings",
      "Configures Media",
    ]);
    // One question a drive, and none by itself soon after.
    expect(asked("files.old_versions")).toHaveLength(3);
    expect(VERSIONS_EVERY_MS).toBeGreaterThanOrEqual(5 * 60_000);
  });

  it("says on a drive's node what is that drive's alone, and stands on the media of those that have it", async () => {
    serve(fake());
    render(<Stones media={["alpha", "beta"]} />);
    show("media");
    await waitFor(() => expect(place("media")?.reading.text).toBe("3 old versions due"));
    const here = place("media")?.within?.(["beta"]);
    expect(here?.reading.text).toBe("None due");
    expect(here?.face.rows.map(({ title, part }) => [title, part])).toEqual([
      ["beta", "versions:beta"],
    ]);
    expect(place("media")?.folders).toHaveLength(2);
    expect(place("media")?.within?.(["gamma"])).toBeNull();
    expect(place("media")?.face.acts.map(({ id }) => id)).toEqual([]);
  });

  it("says of what is due that it is being removed, once it was started", async () => {
    const all = oldVersionsFake({
      now: NOW,
      drives: [alpha({ started: { keep_days: 90, scope: "media" } })],
    });
    serve(all);
    render(<Stones media={[]} />);
    show("versions");
    const line = () => place("versions")?.face.rows[0]?.detail;
    const by = `90 days, audio and video, ${THIS_DRIVES_OWN}`;
    await waitFor(() => expect(line()).toBe(`3 due, 6.5 MB, being removed · ${by}`));
    all.sweep();
    await act(readVersions);
    expect(line()).toBe(`None due · ${by}`);
  });

  it("does not say 'for ever' of a drive whose setting is not here yet", async () => {
    offerSettings(["media"]);
    const all = oldVersionsFake({ now: NOW, drives: [alpha({ notHere: true })] });
    all.setAway(true);
    serve(all);
    render(<Stones media={["alpha"]} />);
    await waitFor(() =>
      expect(place("versions")?.face.rows[0]?.detail).toBe("Its setting is not known here yet"),
    );
    act(() => void place("media")?.face.acts[0]?.run());
    await waitFor(() => expect(settingRows()?.[0]?.value).toBe("Not known"));
    expect(settingRows()[0]).toMatchObject({ layer: SETTING_AWAY, control: null });
  });

  it("is no place where the device has no drive", async () => {
    serve();
    render(<Stones media={[]} />);
    await waitFor(() => expect(asked("app.domains")).toHaveLength(1));
    await waitFor(() => expect(place("versions")).toBeUndefined());
    expect(versionsVm(VERSIONS_SIGN, { read: { drives: [], failed: null }, at: [] })).toBeNull();
  });

  it("has the same setting among those of media, tied to the node that configures it", async () => {
    offerSettings(["media"]);
    const all = fake();
    all.drive("gamma").owner = null;
    serve(all);
    const configures = [{ ...node("alpha", "versions"), title: "Old versions" }];
    render(<Stones media={["alpha", "beta", "gamma"]} settings={configures} />);
    const opened = () => place("media")?.face.acts.find(({ id }) => id === "settings");
    await waitFor(() => expect(opened()).toBeDefined());
    act(() => void opened()?.run());
    await waitFor(() => expect(settingRows()?.[0]?.layer).toContain("due"));
    expect(
      settingRows().map(({ id, layer, control, off }) => [id, layer, control?.kind, off]),
    ).toEqual([
      ["versions:alpha", `${THIS_DRIVES_OWN} · 3 old versions, 6.5 MB due`, "choice", undefined],
      ["versions-of:alpha", THIS_DRIVES_OWN, "choice", undefined],
      ["versions:beta", `${THE_ORGANISATIONS} · none due`, "choice", undefined],
      ["versions-of:beta", THE_ORGANISATIONS, "choice", undefined],
      // Whose it is not has no control, and one sentence.
      ["versions:gamma", THIS_DRIVES_OWN, undefined, expect.stringContaining("Only the operator")],
    ]);
    const { links } = settingsStore.getState().media as { links: { id: string; verb: string }[] };
    expect(links[0]).toEqual(VERSIONS_LINK);
    expect(links[1]).toMatchObject({ verb: "Configures", title: "Old versions" });

    const [days] = settingRows();
    if (days.control?.kind !== "choice") throw new Error("a choice");
    expect(days.label).toBe("Old versions in alpha, days kept");
    expect(days.control.options.map(({ label }) => label)).toEqual([
      "For ever",
      "30",
      "90",
      "180",
      "365",
    ]);
    const choose = days.control.choose;
    let refused: string | null = "";
    await act(async () => {
      refused = await choose("30");
    });
    expect(refused).toBeNull();
    expect(all.drive("alpha").own).toEqual({ keepDays: 30, scope: "media" });
    await waitFor(() => expect(settingRows()[0].layer).toContain("none due"));
    expect(started()).toEqual([]);

    // Another device was first: nothing is written over, and the row says why.
    all.drive("alpha").own = { keepDays: 365, scope: "media" };
    await act(async () => {
      refused = await choose("180");
    });
    expect(refused).toContain("changed elsewhere first");
    expect(all.drive("alpha").own?.keepDays).toBe(365);
  });
});
