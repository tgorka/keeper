/**
 * What keeper does, on the drives' nodes (graph-modules E05 S1): over the real map and the real feeds, with
 * two drives of which `alpha` has every node under a name of its own and `beta` has none.
 */
import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  agentsSessionsSubscribe: vi.fn(async (hear) => {
    hear({ ops: [{ op: "reset", rows: [] }], total: 0 });
    return "sessions";
  }),
  agentsSessionsUnsubscribe: vi.fn(async () => undefined),
  agentApprovalsSubscribe: vi.fn(async (hear) => {
    hear([]);
    return "approvals";
  }),
  agentApprovalsUnsubscribe: vi.fn(async () => undefined),
  wireProposalsSubscribe: vi.fn(async (hear) => {
    hear({ entries: [] });
    return "proposals";
  }),
  wireProposalsUnsubscribe: vi.fn(async () => undefined),
  jobsSubscribe: vi.fn(),
  jobsUnsubscribe: vi.fn(async () => undefined),
  filesSyncOverview: vi.fn(),
  filesReadonlyList: vi.fn(async () => ({ entries: [] })),
  filesReadonlyRoots: vi.fn(async () => []),
  recordingStatus: vi.fn(async () => ({ state: "idle", outputPath: null })),
  proposedTextFolders: vi.fn(async () => ({ folders: [], elsewhere: 0, unread: [] })),
  deviceFacts: vi.fn(),
  logsList: vi.fn(async () => ({ hereAtMs: null, sent: { drive: true, logs: [] } })),
  hqStatusSubscribe: vi.fn(),
  hqStatusUnsubscribe: vi.fn(async () => undefined),
  hqDomainsSubscribe: vi.fn(),
  hqDomainsUnsubscribe: vi.fn(async () => undefined),
  frontendErrorReport: vi.fn(async () => undefined),
}));
vi.mock("@/lib/failure", async (original) => ({
  ...(await original<typeof import("@/lib/failure")>()),
  logFailure: () => () => {},
}));

import RiverView from "@/components/graph-journey/river-view";
import { resetCoreClientForTest } from "@/lib/core";
import {
  deviceFacts,
  filesSyncOverview,
  hqDomainsSubscribe,
  hqStatusSubscribe,
  type JobVm,
  jobsSubscribe,
} from "@/lib/ipc/client";
import { shellRegistryStore } from "@/lib/stores/shell-registry";
import { domainFixture, driveFixture, overviewFixture } from "@/test/drives-sync-fixture";
import { deviceFixture, domainsFixture, statusFixture } from "@/test/hq-status-fixture";
import { flags, goHome, goTo, NO_PINS, rig, river, shellWith } from "@/test/river-map-rig";
import { growRiver, TOPIC_DRIVES, topicRiver } from "../../../dev/river-fixture";
import { placesPort } from "../../../dev/river-places-fixture";
import { ModuleViews } from "./feeds";
import { publishedPlaces, publishedStore, showPlaces } from "./published";
import { readSyncAgain } from "./signals";

/** By module, what alpha calls its node. */
const NODES = {
  activity: "What runs",
  sync: "In step",
  devices: "Machines",
  jobs: "Chores",
  notifications: "The bell",
} as const;
type Module = keyof typeof NODES;
const MODULES = Object.keys(NODES) as Module[];
const nodeOf = (module: Module, drive = "alpha") => `keeper://d/${drive}/node/${drive}-${module}`;

/** The nodes of `drive`: activity at its top, the others in it. */
function shape(drive: "alpha" | "beta", names: Partial<Record<Module, string>>): void {
  const top = names.activity === undefined ? `${drive[0]}-root` : `${drive}-activity`;
  for (const [module, title] of Object.entries(names)) {
    const parent = module === "activity" ? `${drive[0]}-root` : top;
    growRiver.folder(`${drive}-${module}`, title, parent, { module, priority: 1 });
  }
}

const place = (id: string) => publishedStore.getState().places.find((one) => one.id === id);
const strip = () => river().querySelector<HTMLElement>("[data-place-strip]");
const stone = () => document.querySelector<HTMLElement>("[data-place-stone]");
const lines = (at: HTMLElement | null) =>
  [...(at?.querySelectorAll(".place-strip-part") ?? [])].map((line) =>
    [...line.querySelectorAll("span")].map(({ textContent }) => textContent),
  );
const walk = async (...names: string[]) => {
  for (const name of names) {
    const bank = () =>
      [...document.querySelectorAll<HTMLElement>('[data-place="right"]')].find(
        (one) => one.querySelector(".journey-title-text")?.textContent === name,
      );
    await waitFor(() => expect(bank()).toBeDefined());
    fireEvent.click(bank()?.querySelector("[data-stone-button]") as HTMLElement);
    await screen.findByRole("list", { name: `${name} entries` }).catch(() => undefined);
    await waitFor(() =>
      expect(river().querySelector(".journey-face-title-button")).toHaveTextContent(name),
    );
  }
};

/** The map with what the modules say beside it, as keeper's window mounts them. */
const open = async (doc = NO_PINS) => {
  const transport = rig({ domains: TOPIC_DRIVES, keep: true });
  const port = { ...placesPort([], doc), feeds: publishedPlaces, showing: showPlaces };
  render(
    <>
      <RiverView shell={shellWith(port)} />
      <ModuleViews />
    </>,
  );
  await screen.findByRole("list", { name: "All drives entries" });
  // Each feed's code came, and said what it knows.
  await waitFor(() => {
    for (const module of MODULES) {
      expect(place(module)?.reading.text, module).not.toMatch(/^(Loading|Checking)$/);
      expect(place(module), module).toBeDefined();
    }
  });
  return transport;
};

const job = (id: string, over: Partial<JobVm> = {}) =>
  ({
    id,
    kind: "files.import",
    state: "failed",
    attempts: 1,
    maxAttempts: 3,
    ranOn: null,
    submittedAtMs: Date.now() - 60_000,
    updatedAtMs: Date.now() - 1_000,
    endedAtMs: Date.now() - 1_000,
    failure: null,
    waiting: null,
    cancel: null,
    ...over,
  }) as JobVm;
const hearJobs = (by: Record<string, JobVm[]>) =>
  vi.mocked(jobsSubscribe).mockImplementation(async (hear) => {
    hear({
      domains: Object.entries(by).map(([domain, jobs]) => ({
        domain,
        freshness: "current",
        asOfMs: Date.now(),
        jobs,
        pending: [],
      })),
    });
    return "jobs";
  });
const CONFLICTS = ["notes/plan.sync-conflict-20261221-101500-mac2.md"];

beforeEach(() => {
  topicRiver();
  publishedStore.setState({ places: [] });
  hearJobs({ alpha: [], beta: [] });
  vi.mocked(filesSyncOverview).mockResolvedValue(
    overviewFixture(domainFixture("alpha"), domainFixture("beta")),
  );
  vi.mocked(hqStatusSubscribe).mockImplementation(async (hear) => {
    hear(
      statusFixture({
        devices: [deviceFixture("tablet"), deviceFixture("laptop", { thisDevice: true })],
      }),
    );
    return "status";
  });
  vi.mocked(hqDomainsSubscribe).mockImplementation(async (hear) => {
    hear(domainsFixture({ alpha: "personal", beta: "group" }));
    return "domains";
  });
  vi.mocked(deviceFacts).mockImplementation(async () => ({
    atMs: Date.now(),
    cpuPercent: 34,
    memoryUsedBytes: null,
    memoryTotalBytes: null,
    diskFreeBytes: null,
    diskTotalBytes: null,
    keeper: [],
  }));
});
afterEach(() => {
  resetCoreClientForTest();
  vi.restoreAllMocks();
});

describe("what keeper does, on the drives' nodes", () => {
  it.each(
    MODULES.map((module) => [module, NODES[module]]),
  )("stands with %s on its node, which alpha calls %s (E05-REQ-01)", async (module, name) => {
    shape("alpha", NODES);
    await open();
    await waitFor(() => expect(place(module)?.folders).toEqual([nodeOf(module as Module)]));
    await walk(...(module === "activity" ? [name] : [NODES.activity, name]));
    await waitFor(() => expect(strip()?.dataset.placeStrip).toBe(module));
  });

  it("stands on a stone of its own where no drive has the node (E05-REQ-02)", async () => {
    await open({ ...NO_PINS, pins: MODULES.map((id) => ({ kind: "place", id })) });
    for (const module of MODULES) {
      expect(place(module)?.folders).toEqual([]);
      goTo(place(module)?.title ?? "");
      await waitFor(() => expect(stone()?.dataset.placeStone).toBe(module));
      expect(stone()).toHaveTextContent("On this device");
    }
    // Each says there what it says of both drives.
    goTo("Sync");
    await waitFor(() => expect(stone()?.dataset.placeStone).toBe("sync"));
    expect(stone()).toHaveTextContent(/alpha.*Up to date.*beta.*Up to date/);
  });

  it("says in one line each what the modules below activity say (E05-REQ-03)", async () => {
    shape("alpha", NODES);
    shape("beta", NODES);
    hearJobs({ alpha: [job("j1")], beta: [] });
    await open();
    await walk("What runs");
    await waitFor(() =>
      expect(lines(strip())).toEqual([
        ["Sync", "Up to date"],
        ["Devices", "Processor 34%"],
        // The rig calls both drives the person's own and sums nothing.
        ["Tokens", "alpha: Not known; beta: Not known"],
        ["Jobs", "1 job failed"],
        // What was seen is not known in this window, so none is called new.
        ["Notifications", "1 notice"],
        ["Logs", "None sent"],
      ]),
    );
    expect(strip()).toHaveTextContent("1 job failed");
    // A line leads to its module's own node.
    fireEvent.click(within(strip() as HTMLElement).getByRole("button", { name: /^Jobs/ }));
    await waitFor(() => expect(strip()?.dataset.placeStrip).toBe("jobs"));
    expect(river()).toHaveTextContent("Chores");
  });

  it("says on alpha's node nothing of beta's conflict, which has a stone (E05-REQ-07)", async () => {
    shape("alpha", NODES);
    vi.mocked(filesSyncOverview).mockResolvedValue(
      overviewFixture(
        domainFixture("alpha"),
        domainFixture("beta", { drives: [driveFixture("main", { conflicts: CONFLICTS })] }),
      ),
    );
    await open();
    await waitFor(() => expect(place("sync")?.reading.text).toBe("1 conflict"));
    await walk("What runs");
    await waitFor(() => expect(lines(strip())[0]).toEqual(["Sync", "Up to date"]));
    expect(strip()).not.toHaveTextContent(/beta|conflict/);
    // Its line leads to the node that says it, though the flag of Sync has more to say.
    fireEvent.click(within(strip() as HTMLElement).getByRole("button", { name: /^Sync/ }));
    await waitFor(() => expect(strip()?.dataset.placeStrip).toBe("sync"));
    expect(river()).toHaveTextContent("In step");
    expect(strip()).toHaveTextContent("Up to date");
    expect(strip()).not.toHaveTextContent(/beta|conflict/);

    // The stone of its own has all of it.
    fireEvent.click(within(strip() as HTMLElement).getByRole("button", { name: /^All of Sync/ }));
    await waitFor(() => expect(stone()?.dataset.placeStone).toBe("sync"));
    expect(stone()).toHaveTextContent("beta");
    expect(stone()).toHaveTextContent("1 conflict");
  });

  it("has no devices stone in a drive of several people (E05-REQ-08, INV-1)", async () => {
    shape("alpha", NODES);
    shape("beta", { activity: "Doings", devices: "Gadgets" });
    growRiver.folder("beta-cables", "Cables", "beta-devices");
    await open();
    await waitFor(() => expect(place("devices")?.folders).toEqual([nodeOf("devices")]));
    // Beta alone: its node of the same module is a plain folder, and its activity has no line of devices.
    fireEvent.click(within(river()).getByRole("button", { name: "alpha" }));
    await walk("Doings");
    await waitFor(() => expect(strip()?.dataset.placeStrip).toBe("activity"));
    expect(lines(strip()).map(([title]) => title)).not.toContain("Devices");
    await walk("Gadgets");
    expect(strip()).toBeNull();
    expect(river()).not.toHaveTextContent(/laptop|tablet|34%/);
  });

  it("lets a drive go that the person takes off the map, from the lines and from the flag's way", async () => {
    shape("alpha", NODES);
    shape("beta", { activity: "Doings", sync: "Copies" });
    vi.mocked(filesSyncOverview).mockResolvedValue(
      overviewFixture(
        domainFixture("alpha"),
        domainFixture("beta", { drives: [driveFixture("main", { conflicts: CONFLICTS })] }),
      ),
    );
    await open({ ...NO_PINS, pins: [{ kind: "place", id: "sync" }] });
    await waitFor(() => expect(place("sync")?.folders).toHaveLength(2));
    await walk("What runs");
    await waitFor(() => expect(lines(strip())[0]).toEqual(["Sync", "1 conflict"]));
    fireEvent.click(within(river()).getByRole("button", { name: "beta" }));
    await waitFor(() => expect(lines(strip())[0]).toEqual(["Sync", "Up to date"]));
    // The flag is for every drive: what it says is not on the node that is left.
    expect(flags()).toHaveTextContent("1 conflict");
    goTo("Sync");
    await waitFor(() => expect(stone()?.dataset.placeStone).toBe("sync"));
  });

  it("leads from its flag to the node that says what the flag says, else to its own stone", async () => {
    shape("alpha", NODES);
    await open({ ...NO_PINS, pins: [{ kind: "place", id: "sync" }] });
    await waitFor(() => expect(place("sync")?.folders).toEqual([nodeOf("sync")]));
    goTo("Sync");
    await waitFor(() => expect(strip()?.dataset.placeStrip).toBe("sync"));
    expect(stone()).toBeNull();

    // Beta, which has no such node, is what the flag speaks of from now on.
    vi.mocked(filesSyncOverview).mockResolvedValue(
      overviewFixture(
        domainFixture("alpha"),
        domainFixture("beta", { drives: [driveFixture("main", { conflicts: CONFLICTS })] }),
      ),
    );
    await act(() => readSyncAgain());
    await waitFor(() => expect(flags()).toHaveTextContent("1 conflict"));
    await goHome();
    goTo("Sync");
    await waitFor(() => expect(stone()?.dataset.placeStone).toBe("sync"));
    expect(stone()).toHaveTextContent("beta");
  });

  it("takes a merged stone for all of its drives, and marks each row with its own", async () => {
    shape("alpha", NODES);
    shape("beta", { activity: "Doings", sync: "Copies" });
    vi.mocked(filesSyncOverview).mockResolvedValue(
      overviewFixture(
        domainFixture("alpha"),
        domainFixture("beta", { drives: [driveFixture("main", { conflicts: CONFLICTS })] }),
      ),
    );
    await open();
    await waitFor(() =>
      expect(place("sync")?.folders).toEqual([nodeOf("sync"), nodeOf("sync", "beta")]),
    );
    await walk("What runs");
    await waitFor(() => expect(lines(strip())[0]).toEqual(["Sync", "1 conflict"]));
    // A drive this device holds and the map does not has no part in it, though these are all of the map's.
    vi.mocked(filesSyncOverview).mockResolvedValue(
      overviewFixture(
        domainFixture("alpha"),
        domainFixture("beta"),
        domainFixture("gamma", { error: "The store is locked." }),
      ),
    );
    await act(() => readSyncAgain());
    await waitFor(() => expect(place("sync")?.reading.text).toBe("gamma not checked"));
    expect(lines(strip())[0]).toEqual(["Sync", "Up to date"]);
    expect(place("sync")?.face.rows.map(({ drive }) => drive?.domain)).toEqual([
      "alpha",
      "beta",
      "gamma",
    ]);
  });

  it("has a drive's settings on its node, each with its layer (E05-REQ-04)", async () => {
    shape("alpha", NODES);
    await open();
    await walk("What runs", "In step");
    await waitFor(() => expect(strip()?.dataset.placeStrip).toBe("sync"));
    const press = within(strip() as HTMLElement).getByRole("button", { name: "Settings" });
    await act(async () => void fireEvent.click(press));
    await waitFor(() => expect(strip()?.querySelectorAll("[data-setting]").length).toBe(3));
    const settings = [...(strip()?.querySelectorAll<HTMLElement>("[data-setting]") ?? [])];
    expect(settings.map(({ dataset }) => dataset.setting)).toEqual([
      "folder:alpha/main",
      "kept:alpha/main",
      "release:alpha/main",
    ]);
    expect(settings[0]).toHaveTextContent("this device");
    expect(settings[2]).toHaveTextContent("keeper's own");
  });
});

describe("the fills of keeper's own doings", () => {
  it("are declared for the five modules, with settings where there are any", () => {
    const fills = (slot: string) =>
      (shellRegistryStore.getState().registry?.slots ?? [])
        .find(({ id }) => id === slot)
        ?.fills.map(({ id }) => id.split(".")[0])
        .filter((module) => module in NODES)
        .sort();
    expect(fills("node/view/v1")).toEqual([...MODULES].sort());
    // Jobs leads to its section of Settings, and Activity has only what its parts have.
    expect(fills("node/settings/v1")).toEqual(["devices", "notifications", "sync"]);
  });
});
