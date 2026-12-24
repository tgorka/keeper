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
  KEEP_LABEL,
  LISTED,
  MORE_LABEL,
  MOVED_SENTENCE,
  NOTHING_DUE,
  questionOf,
  REMOVE_LABEL,
  START_AWAY,
  START_FORBIDDEN,
  START_UNANSWERED,
  STARTED_ELSEWHERE,
  STARTED_SENTENCE,
  SWEPT_EVERY_MS,
  SWEPT_SENTENCE,
  TRY_LABEL,
} from "./old-versions-open";
import {
  dayOf,
  NO_VERSIONS,
  readVersions,
  SERVER_OLDER,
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
    press(REMOVE_LABEL);
    await waitFor(() => expect(question()).not.toBeNull());
    expect(started()).toEqual([]);
    expect(question()).toHaveFocus();
    expect(question()).toHaveTextContent(
      "Remove 3 old versions, 6.5 MB, from this drive? They cannot be brought back in keeper. Named versions stay.",
    );
    expect(question()).toHaveTextContent(
      "The setting: 90 days, audio and video; files/code: 7 days; files/google: as the rest of the drive.",
    );
    expect(button(REMOVE_LABEL)).toBeNull();
    fireEvent.click(button("Remove 3 old versions") as HTMLElement);
    fireEvent.click(button("Starting…") as HTMLElement);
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
    const looks = () => every.mock.calls.filter(([, ms]) => ms === SWEPT_EVERY_MS);
    await openPage();
    expect(looks()).toEqual([]);
    press(REMOVE_LABEL);
    await waitFor(() => expect(question()).not.toBeNull());
    press("Remove 3 old versions");
    await said(STARTED_SENTENCE);
    expect(looks()).toHaveLength(1);
    const tick = async () => {
      const before = asked("files.old_versions").length;
      const [look] = looks()[looks().length - 1];
      await act(async () => (look as () => void)());
      await waitFor(() => expect(asked("files.old_versions").length).toBeGreaterThan(before));
    };
    await tick();
    expect(page()).toHaveTextContent(STARTED_SENTENCE);
    expect(rows("Due now, the largest first")).toHaveLength(DUE);
    fake.sweep();
    await tick();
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
    expect(await said(STARTED_ELSEWHERE)).toBeInTheDocument();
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

  it("asks nothing when another device changed the days before the press, and shows the new list", async () => {
    const fake = oldVersionsFake({ now: NOW, drives: [alpha()] });
    serve(fake);
    await openPage();
    fake.drive("alpha").own = { keepDays: 30, scope: "media" };
    press(REMOVE_LABEL);
    expect(await said(MOVED_SENTENCE)).toBeInTheDocument();
    expect(question()).toBeNull();
    expect(rows("Due now, the largest first")).toHaveLength(DUE + 1);
    expect(setting()).toHaveTextContent("30 days, audio and video");
    expect(started()).toEqual([]);
  });

  it("starts nothing when the days changed under the question, and does not try again by itself", async () => {
    const fake = oldVersionsFake({ now: NOW, drives: [alpha()] });
    serve(fake);
    await openPage();
    fake.beforeStart(() => {
      fake.drive("alpha").own = { keepDays: 30, scope: "media" };
    });
    press(REMOVE_LABEL);
    await waitFor(() => expect(question()).not.toBeNull());
    press("Remove 3 old versions");
    expect(await said(MOVED_SENTENCE)).toBeInTheDocument();
    expect(fake.starts).toHaveLength(1);
    expect(fake.drive("alpha").started).toBeNull();
    expect(rows("Due now, the largest first")).toHaveLength(DUE + 1);
    expect(question()).toBeNull();
    // The new list may be started, by another press and another question.
    expect(button(REMOVE_LABEL)).not.toBeNull();
    fake.sweep();
    expect(fake.removedAt("walk", "1")).toBeUndefined();
  });

  it("says why it was not started, and what nobody can say", async () => {
    const fake = oldVersionsFake({ now: NOW, drives: [alpha({ owner: false }), drive("beta")] });
    serve(fake);
    await openPage();
    const start = async () => {
      press(REMOVE_LABEL);
      await waitFor(() => expect(question()).not.toBeNull());
      press("Remove 3 old versions");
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
    await waitFor(() => expect(rows("Due now, the largest first")).toHaveLength(DUE + 1));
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
    await waitFor(() => expect(settingRows()[0].layer).toContain("4 old versions"));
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
