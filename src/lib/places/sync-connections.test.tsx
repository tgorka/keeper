import { act, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const ipc = vi.hoisted(() => ({
  connectionsSubscribe: vi.fn(),
  connectionsUnsubscribe: vi.fn(async () => undefined),
  connectionSyncNow: vi.fn(),
  filesSyncOverview: vi.fn(),
  frontendErrorReport: vi.fn(async () => undefined),
}));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  ...ipc,
}));

import type { PlaceVm } from "@/components/graph-journey/places/contract";
import { momentWords } from "@/lib/connections";
import type { ConnectionRunsVm } from "@/lib/ipc/gen/ConnectionRunsVm";
import type { ConnectionsVm } from "@/lib/ipc/gen/ConnectionsVm";
import { filesTargetStore } from "@/lib/stores/files-target";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import {
  connectionFixture,
  connectionsFixture,
  documentFixture,
  findFixture,
  followingFixture,
  lateFixture,
  NOON,
  runsFixture,
} from "@/test/connections-fixture";
import { domainFixture, driveFixture, overviewFixture } from "@/test/drives-sync-fixture";
import { followedStore } from "./followed";
import { owe } from "./owed-deletes";
import { publishedStore, showPlaces } from "./published";
import { SyncPlace, syncVm } from "./sync";
import { followedOf } from "./sync-connections";
import { NOT_READ, type SyncRead } from "./sync-state";

const HOUR = 3_600_000;
const BRIEF = "10-projects/harbor/brief.sync-conflict-20261221-101500-mac2.md";
const read: SyncRead = {
  ...NOT_READ,
  vm: overviewFixture(domainFixture("alpha"), domainFixture("beta")),
};
const vmOf = (connections: ConnectionsVm, from = read): PlaceVm => {
  const followed = followedOf({ value: connections, failed: null });
  const vm = syncVm(from, [], () => null, { followed });
  if (vm === null) throw new Error("Sync is not on the map");
  return vm;
};
/** What stands under the drives, in words. */
const said = (vm: Pick<PlaceVm, "face">) =>
  vm.face.rows
    .filter(({ id }) => !id.startsWith("drive:"))
    .map(({ title, detail, inset }) => [inset ? `- ${title}` : title, detail]);
const one = (runs: Partial<ConnectionRunsVm>, current = true) =>
  connectionsFixture(
    followingFixture("alpha", [connectionFixture({ runs: runsFixture(runs) })], { current }),
  );

describe("a drive's connections under Sync (E11-REQ-25)", () => {
  it("say when the next run is, and how the last one went", () => {
    const vm = vmOf(one({}));
    expect(said(vm)).toEqual([
      ["code", `Next run ${momentWords(NOON + 21 * HOUR)}`],
      ["- Last run", "3 added, 1 changed"],
    ]);
    expect(vm.face.rows.find(({ title }) => title === "Last run")?.atMs).toBe(NOON - 3 * HOUR);
    expect(vm.reading).toMatchObject({ tone: "quiet", text: "Up to date" });
    // The drives and their own button are as they were.
    expect(vm.face.rows.slice(0, 2).map(({ title }) => title)).toEqual(["alpha", "beta"]);
    expect(vm.face.acts.map(({ id }) => id)).toEqual(["now"]);
  });

  it("list two conflicts and what was skipped, and each conflict leads to its file", async () => {
    const at = { drive: "main", folder: "files/code/app", entryId: "e1" };
    const changed = { kind: "changed_here", why: "Changed here, so the runner leaves it" };
    const vm = vmOf(
      one({
        found: {
          endedMs: NOON - 3 * HOUR,
          conflicts: [
            findFixture("app/main.rs", {
              ...changed,
              entryId: "e1",
              file: { ...at, name: "main.rs", node: null },
            }),
            findFixture("app/lib.rs", {
              ...changed,
              entryId: "e2",
              file: { ...at, entryId: "e2", name: "lib.rs", node: "n2" },
            }),
          ],
          skipped: [findFixture("app/latest", { why: "it is a link" })],
          offered: [findFixture("old.md")],
          more: 7,
        },
      }),
    );
    expect(said(vm).slice(2)).toEqual([
      ["- main.rs", "Changed here, so the runner leaves it, in files/code/app"],
      ["- lib.rs", "Changed here, so the runner leaves it, in files/code/app"],
      ["- old.md", "Gone at the source, kept here, in files/code"],
      ["- latest", "Not brought: it is a link, in files/code/app"],
      ["- 7 more the run did not list", undefined],
    ]);
    expect(vm.reading).toMatchObject({ tone: "warn", text: "2 conflicts" });
    const [inFiles, onTheMap] = vm.face.rows.filter(({ icon }) => icon === "conflict");
    expect(onTheMap.target).toEqual({ to: "file", link: "keeper://d/alpha/node/n2" });
    if (inFiles.target?.to !== "elsewhere") throw new Error("it leads to Files");
    inFiles.target.run();
    // Its folder is asked for the node first; here nothing answers, so Files has it.
    await vi.waitFor(() =>
      expect(filesTargetStore.getState().target).toMatchObject({ domain: "alpha", ...at }),
    );
  });

  it("list every conflict, which waits for the person, and the first twenty of what was not brought", () => {
    const many = Array.from({ length: 23 }, (_, n) => findFixture(`f${n}.md`));
    const found = { endedMs: NOON, conflicts: many, skipped: many, offered: [], more: 0 };
    const vm = vmOf(one({ found }));
    expect(vm.face.rows.filter(({ icon }) => icon === "conflict")).toHaveLength(23);
    const rows = said(vm);
    expect(rows).toHaveLength(2 + 23 + 20 + 1);
    expect(rows[rows.length - 1][0]).toBe("- 3 more not brought");
  });

  it("say why a run failed, and that its folder is not there", () => {
    const failed = {
      end: "failed" as const,
      endedMs: NOON,
      why: "The operator has not opened this folder to the runner yet.",
      told: null,
      counts: null,
    };
    const runs = runsFixture({ last: failed });
    const drive = followingFixture("alpha", [connectionFixture({ runs, targetMissing: true })]);
    const vm = vmOf(connectionsFixture(drive));
    expect(said(vm)).toEqual([
      ["code", `Failed. Next run ${momentWords(NOON + 21 * HOUR)}`],
      ["- No folder files/code in this drive", "Make it first. A runner never does."],
      ["- Last run", "Failed. The operator has not opened this folder to the runner yet."],
    ]);
    expect(vm.reading).toMatchObject({ tone: "warn", text: "code failed" });
  });

  it("say so when only a person starts one, and nothing of a time nobody knows", () => {
    const manual = connectionFixture({
      document: documentFixture({ every: "manual" }),
      runs: runsFixture({ dueMs: null }),
    });
    const fresh = connectionFixture({
      name: "new",
      runs: runsFixture({ dueMs: null, last: null, noRun: "It has not run yet." }),
    });
    const vm = vmOf(connectionsFixture(followingFixture("alpha", [manual, fresh])));
    expect(said(vm).map(([title, detail]) => [title, detail])).toEqual([
      ["code", "Runs only when asked"],
      ["- Last run", "3 added, 1 changed"],
      ["new", "It has not run yet."],
    ]);
  });

  it("show one this keeper cannot read, with nothing to press", () => {
    const sentence = "This keeper does not know this kind of source.";
    const unread = connectionFixture({ document: null, unread: { sentence, text: "x" } });
    const vm = vmOf(connectionsFixture(followingFixture("alpha", [unread])));
    expect(said(vm)[0]).toEqual(["code", sentence]);
    expect(vm.face.rows[2].acts).toEqual([]);
  });
});

describe("a runner that does not come (E11-REQ-26)", () => {
  const late = connectionsFixture(
    followingFixture("alpha", [connectionFixture({ runs: lateFixture() })]),
  );

  it("is named, with since when", () => {
    const vm = vmOf(late);
    expect(said(vm)[0]).toEqual([
      "code",
      `Late since ${momentWords(NOON - 2 * HOUR)}: runner-1 has not started it`,
    ]);
    expect(vm.reading).toMatchObject({ tone: "warn", text: "code late" });
  });

  it("does not take the flag from a drive that needs the person first", () => {
    const beta = domainFixture("beta", { drives: [driveFixture("main", { conflicts: [BRIEF] })] });
    const vm = overviewFixture(domainFixture("alpha"), beta);
    expect(vmOf(late, { ...read, vm }).reading.text).toBe("1 conflict");
  });
});

describe("Sync now of a connection (E11-REQ-27)", () => {
  const states: [ConnectionRunsVm["open"], string][] = [
    [
      { state: "sending", asked: true, runner: "runner-1", sinceMs: NOON },
      "Asked for, and on its way to the server",
    ],
    [
      { state: "waiting", asked: true, runner: "runner-1", sinceMs: NOON },
      `Waits for runner-1 since ${momentWords(NOON)}`,
    ],
    [
      { state: "running", asked: true, runner: "runner-1", sinceMs: NOON },
      `Running on runner-1 since ${momentWords(NOON)}`,
    ],
  ];

  it.each(states)("is told as it goes: %o", (open, words) => {
    const vm = vmOf(one({ open, askOff: "A run is under way." }));
    expect(said(vm)[0]).toEqual(["code", words]);
    const act = vm.face.rows[2].acts?.[0];
    expect(act).toMatchObject({ label: "Sync now", off: "A run is under way." });
  });

  it("asks for that connection of that drive, and says why it was not taken", async () => {
    const vm = vmOf(
      connectionsFixture(
        followingFixture("alpha"),
        followingFixture("beta", [connectionFixture({ runs: null })]),
      ),
    );
    ipc.connectionSyncNow.mockResolvedValue("Only an editor of this drive can start a run.");
    const beta = vm.face.rows.find(({ id }) => id === "connection:beta/code");
    expect(beta?.detail).toBe("Its runs are not on this device yet.");
    expect(beta?.acts?.[0].off).toBeNull();
    expect(await beta?.acts?.[0].run()).toContain("an editor");
    expect(ipc.connectionSyncNow).toHaveBeenLastCalledWith("beta", "code");
    const refused = vmOf(one({ askRefused: "Only an editor of this drive can start a run." }));
    expect(said(refused)[1]).toEqual([
      "- The run you asked for did not start",
      "Only an editor of this drive can start a run.",
    ]);
  });
});

describe("two drives (INV-1)", () => {
  const both = connectionsFixture(
    followingFixture("alpha"),
    followingFixture("beta", [
      connectionFixture({
        document: documentFixture({ runner: "runner-2" }),
        runs: lateFixture(),
      }),
    ]),
  );

  it("with a connection of one name are two rows, each with its drive's name in sight", () => {
    const rows = vmOf(both).face.rows.filter(({ id }) => id.startsWith("connection:"));
    expect(rows.map(({ id, title, drive }) => [id, title, drive])).toEqual([
      ["connection:alpha/code", "code", { domain: "alpha" }],
      ["connection:beta/code", "code", { domain: "beta" }],
    ]);
    expect(rows.every(({ namesDrive, actsStay }) => namesDrive && actsStay)).toBe(true);
    expect(vmOf(both).face.rows.every(({ drive }) => drive != null)).toBe(true);
  });

  it("stand on each drive's node with that drive's alone", () => {
    const vm = vmOf(both);
    expect(vm.reading.text).toBe("code late");
    const alone = vm.within?.(["alpha"]);
    expect(alone?.reading.text).toBe("Up to date");
    expect(alone && said(alone).map(([title]) => title)).toEqual(["code", "- Last run"]);
    expect(JSON.stringify(alone)).not.toMatch(/beta|runner-2/);
  });

  it("calls nobody late from out of reach, and says that it is what was heard last", () => {
    const vm = vmOf(one({ dueMs: NOON - 26 * HOUR, due: true }, false));
    expect(said(vm)[0][1]).toBe(`As last heard: Due since ${momentWords(NOON - 26 * HOUR)}`);
  });
});

describe("on the map", () => {
  const place = () => publishedStore.getState().places.find(({ id }) => id === "sync");
  let hear: (vm: ConnectionsVm) => void = () => {};

  beforeEach(() => {
    publishedStore.setState({ places: [] });
    primaryViewStore.getState().setView("home");
    ipc.filesSyncOverview.mockResolvedValue(read.vm);
    ipc.connectionsSubscribe.mockReset().mockImplementation(async (on: typeof hear) => {
      hear = on;
      return "s1";
    });
  });
  afterEach(() => vi.clearAllMocks());

  it("come once the map has drawn, follow the stream, and lead to their settings", async () => {
    const { unmount } = render(<SyncPlace />);
    await act(() => new Promise((resolve) => setTimeout(resolve, 20)));
    expect(ipc.connectionsSubscribe).not.toHaveBeenCalled();
    act(() => showPlaces(["sync"]));
    await vi.waitFor(() => expect(ipc.connectionsSubscribe).toHaveBeenCalledTimes(1));
    act(() => hear(connectionsFixture(followingFixture("alpha"))));
    await vi.waitFor(() => expect(place()?.face.rows).toHaveLength(4));
    const target = place()?.face.rows[2].target;
    if (target?.to !== "elsewhere") throw new Error("it leads to Settings");
    target.run();
    expect(settingsUiStore.getState().reveal?.section).toBe("connections");

    // A press is answered with the name of the drive that was asked, and a refusal is not that.
    const press = (at: number) => act(async () => place()?.face.rows[at].acts?.[0].run());
    ipc.connectionSyncNow.mockResolvedValue("Only an editor of this drive can start a run.");
    await press(2);
    expect(place()?.face.note).toBeNull();
    ipc.connectionSyncNow.mockResolvedValue(null);
    await press(2);
    await vi.waitFor(() => expect(place()?.face.note).toBe("Asked for a run of code in alpha."));
    expect(place()?.within?.(["alpha"])?.face.note).toBe("Asked for a run of code in alpha.");
    expect(place()?.within?.(["beta"])?.face.note).toBeNull();

    // The rows of a file in two versions are made anew when a delete is sent, and when it is answered.
    const { versions } = followedStore.getState();
    const entry = { id: "e-2", revision: "3" };
    act(() => owe({ server: "https://hq.example", domain: "alpha", entry }, "deleted", () => {}));
    expect(versions).not.toBeNull();
    expect(followedStore.getState().versions).not.toBe(versions);
    unmount();
    expect(ipc.connectionsUnsubscribe).toHaveBeenCalledWith("s1");
    expect(place()).toBeUndefined();
  });
});
