import { act, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  agentsSessionsSubscribe: vi.fn(async (hear) => {
    hear({ ops: [{ op: "reset", rows: [] }], total: 0 });
    return "sessions";
  }),
  agentsSessionsUnsubscribe: vi.fn(async () => undefined),
  agentApprovalsSubscribe: vi.fn(),
  agentApprovalsUnsubscribe: vi.fn(async () => undefined),
  wireProposalsSubscribe: vi.fn(),
  wireProposalsUnsubscribe: vi.fn(async () => undefined),
  jobsSubscribe: vi.fn(),
  jobsUnsubscribe: vi.fn(async () => undefined),
  filesSyncOverview: vi.fn(),
  recordingStatus: vi.fn(),
  recordingSessionMeta: vi.fn(),
  proposedTextFolders: vi.fn(),
  frontendErrorReport: vi.fn(async () => undefined),
}));

import type { PlacesChange } from "@/components/graph-journey/places/contract";
import { IDLE_RECORDING_STATUS } from "@/hooks/use-recording-session";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import {
  type AgentApprovalVm,
  agentApprovalsSubscribe,
  filesSyncOverview,
  type JobVm,
  jobsSubscribe,
  proposedTextFolders,
  recordingSessionMeta,
  recordingStatus,
  type WireProposalVm,
  wireProposalsSubscribe,
} from "@/lib/ipc/client";
import { keepQuiet } from "@/lib/quiet";
import { riverFailureStore } from "@/lib/room/river-state";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import {
  diskEncryptionNoticeStore,
  resetDiskEncryptionNoticeForTest,
} from "@/lib/stores/disk-encryption-notice";
import { platformStore } from "@/lib/stores/platform";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { proposedChangesStore, resetChangesForTest } from "@/lib/stores/proposed-changes";
import { resetDraftedForTest } from "@/lib/stores/proposed-drafts";
import {
  askedTextsStore,
  proposedTextsStoneStore,
  refreshTexts,
  resetProposedTextsStoneForTest,
} from "@/lib/stores/proposed-texts";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import { domainFixture, driveFixture, overviewFixture } from "@/test/drives-sync-fixture";
import {
  productFixture,
  proposedTextsFake,
  studyFixture,
} from "../../../dev/proposed-texts-fixture";
import { docFixture, placesPort } from "../../../dev/river-places-fixture";
import { waiting } from "./changes";
import { NO_SOURCE } from "./device-source";
import type { NoticeSignals } from "./notices";
import { NotificationsPlace, notificationsVm, SEEN_NOTE } from "./notifications";
import { publishedStore, showPlaces } from "./published";
import { requestedNodeStore, resetRequestedPlaceForTest } from "./requested-place";
import { recordingsSignal, syncSignal } from "./signals";
import { SyncPlace } from "./sync";
import { NOT_READ } from "./sync-state";

const place = () => publishedStore.getState().places.find(({ id }) => id === "notifications");
const rows = () => place()?.face.rows.map(({ title, fresh }) => [title, fresh]);
const later = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));

const approval = (id: string, sessionId: string) =>
  ({
    id,
    database: "neuradrive",
    sessionId,
    summary: `ask ${id}`,
    createdAtMs: Date.now(),
  }) as AgentApprovalVm;

/** What programs on this computer drafted: read once, and nothing after it. */
const drafted = (answer: () => Promise<unknown>) =>
  resetCoreClientForTest({
    call: (operation: string) =>
      operation === "messages.drafts" ? answer() : new Promise(() => {}),
  } as unknown as CoreClient);

/** The approvals keeper streams now; the test says what they are next. */
let approve: (rows: AgentApprovalVm[]) => void;

beforeEach(() => {
  vi.useFakeTimers({ now: new Date(2026, 11, 22, 12) });
  vi.mocked(agentApprovalsSubscribe)
    .mockReset()
    .mockImplementation(async (hear) => {
      approve = hear;
      hear([approval("a1", "s1"), approval("a2", "s2")]);
      return "approvals";
    });
  vi.mocked(wireProposalsSubscribe)
    .mockReset()
    .mockRejectedValue({ code: "unsupported", message: "Not part of this build." });
  vi.mocked(jobsSubscribe)
    .mockReset()
    .mockImplementation(async (hear) => {
      hear({ domains: [] });
      return "jobs";
    });
  vi.mocked(filesSyncOverview)
    .mockReset()
    .mockResolvedValue(overviewFixture(domainFixture("neuradrive")));
  vi.mocked(proposedTextFolders)
    .mockReset()
    .mockResolvedValue({ folders: [], elsewhere: 0, unread: [] });
  vi.mocked(recordingStatus).mockReset().mockResolvedValue(IDLE_RECORDING_STATUS);
  vi.mocked(recordingSessionMeta).mockReset();
  resetDraftedForTest();
  resetRequestedPlaceForTest();
  resetProposedTextsStoneForTest();
  resetDiskEncryptionNoticeForTest();
  riverFailureStore.getState().setFailed(false);
  capabilitiesStore.getState().applySnapshot({ ...DEFAULT_CAPABILITIES, trayIcon: true });
  primaryViewStore.setState({ view: "inbox" });
  settingsUiStore.getState().clearReveal();
  drafted(async () => ({ revision: 1, drafts: [] }));
  showPlaces(["notifications"]);
});
afterEach(() => {
  resetDraftedForTest();
  resetRequestedPlaceForTest();
  resetProposedTextsStoneForTest();
  resetDiskEncryptionNoticeForTest();
  riverFailureStore.getState().setFailed(false);
  settingsUiStore.getState().clearReveal();
  resetCoreClientForTest();
  vi.useRealTimers();
});

describe("Notifications on one drive's node (E05-REQ-07)", () => {
  const conflicts = ["notes/brief.sync-conflict-20261221-101500-mac2.md"];
  const failed = (id: string) =>
    ({
      id,
      kind: "files.import",
      state: "failed",
      endedAtMs: Date.now() - 1_000,
      updatedAtMs: Date.now() - 1_000,
      failure: null,
    }) as JobVm;
  const domain = (name: string, ...jobs: JobVm[]) => ({
    domain: name,
    freshness: "current" as const,
    asOfMs: Date.now(),
    jobs,
    pending: [],
  });
  const proposal = (proposalId: string, domain: string) =>
    ({ proposalId, domain, status: "open", madeAtMs: Date.now() }) as WireProposalVm;
  const signals = (): NoticeSignals => ({
    nowMs: Date.now(),
    agents: { value: [], failed: null },
    approvals: {
      value: [{ ...approval("a1", "s1"), database: "alpha" }, approval("b1", "s2")].map((one) =>
        one.database === "alpha" ? one : { ...one, database: "beta" },
      ),
      failed: null,
    },
    // One row on the whole stone, which names both.
    proposals: {
      value: { entries: [proposal("p1", "alpha"), proposal("p2", "beta")] },
      failed: null,
    },
    texts: { value: { folders: [], elsewhere: 0, unread: [] }, failed: null },
    drafts: { value: [], failed: null },
    sync: {
      ...NOT_READ,
      vm: overviewFixture(
        domainFixture("alpha"),
        domainFixture("beta", { drives: [driveFixture("main", { conflicts })] }),
      ),
    },
    jobs: { value: { domains: [domain("alpha", failed("j1")), domain("beta")] }, failed: null },
    recordings: [],
    source: NO_SOURCE,
    update: { kind: "available", version: "9.9.9" },
    failures: [],
    faults: [{ domain: "beta", key: "features", sentence: "Not a list." }],
    diskEncryption: null,
    hidden: [],
  });

  it("lists what is about that drive, counts it anew, and marks it alone as seen", () => {
    const see = vi.fn(() => null);
    const vm = notificationsVm(signals(), {}, see);
    expect(vm.reading.text).toBe("7 new");
    expect(vm.face.links.map(({ id, title }) => [id, title])).toEqual([
      ["sync", "Sync"],
      ["messages", "Messages"],
      ["jobs", "Jobs"],
      ["settings", "Settings"],
    ]);
    const alone = vm.within?.(["alpha"]);
    expect(alone?.reading.text).toBe("3 new");
    expect(alone?.face.rows.map(({ title }) => title).sort()).toEqual([
      "1 change waits for you",
      "An agent asks: ask a1",
      "Files import failed",
    ]);
    expect(JSON.stringify(alone)).not.toMatch(/beta|9\.9\.9/);
    void alone?.face.acts[0].run();
    expect([...vi.mocked(see).mock.calls.flat(2)].sort()).toEqual([
      "approval:a1",
      "job:j1",
      "proposal:p1",
    ]);
    // Its notices were seen there; those of the other drive are still new.
    const seen = { "approval:a1": 1, "job:j1": 1, "proposal:p1": 1 };
    const then = notificationsVm(signals(), seen, see);
    expect(then.within?.(["alpha"])?.reading.text).toBe("All seen");
    expect(then.within?.(["beta"])?.reading.text).toBe("4 new");
  });

  it("tells a drive's node of the texts that wait in that drive alone", () => {
    const folder = (domain: string) => ({
      server: "local",
      domain,
      id: `f-${domain}`,
      link: `keeper://${domain}`,
      title: `Folder of ${domain}`,
      count: 2,
      newest: "r1",
      newestAtMs: Date.now(),
    });
    const texts = {
      value: { folders: [folder("alpha"), folder("beta")], elsewhere: 0, unread: [] },
      failed: null,
    };
    const whole = notificationsVm({ ...signals(), texts }, {}, () => null);
    expect(whole.reading.text).toBe("9 new");
    const alone = whole.within?.(["alpha"]);
    expect(alone?.reading.text).toBe("4 new");
    expect(JSON.stringify(alone)).toContain("Folder of alpha");
    expect(JSON.stringify(alone)).not.toContain("Folder of beta");
  });

  it("does not call a drive's notices seen while they were not read (E05-REQ-06)", () => {
    const unread = { ...signals(), jobs: { value: null, failed: "Not read." }, proposals: NONE };
    const alone = notificationsVm({ ...unread, approvals: NONE }, {}, () => null).within?.([
      "alpha",
    ]);
    expect(alone?.reading).toMatchObject({ tone: "warn", text: "Not checked" });
  });

  it("shows a device-wide unencrypted-disk notice on the whole stone, and excludes it from a single drive's node (E08-REQ-02)", () => {
    const diskEncryption = {
      id: "disk-encryption:1",
      title: "This disk is not encrypted",
      detail: "Turn on LUKS disk encryption to protect keeper's files at rest.",
    };
    const whole = notificationsVm({ ...signals(), diskEncryption }, {}, () => null);
    expect(whole.reading.text).toBe("8 new");
    expect(whole.face.rows.map(({ title }) => title)).toContain(diskEncryption.title);
    const alone = whole.within?.(["alpha"]);
    expect(alone?.reading.text).toBe("3 new");
    expect(alone?.face.rows.map(({ title }) => title)).not.toContain(diskEncryption.title);
  });
});

const NONE = { value: null, failed: null };

describe("the texts a model proposed", () => {
  const { folders } = proposedTextsFake([studyFixture(), productFixture()]).folders();
  const waiting = (...some: typeof folders) =>
    vi.mocked(proposedTextFolders).mockResolvedValue({ folders: some, elsewhere: 0, unread: [] });
  const show = async () => {
    render(<NotificationsPlace kept={placesPort([], docFixture())} />);
    await later(0);
  };

  it("say on their folder's stone how many wait, lead directly to the folder stone on the River, refresh immediately, and fall back to Settings when River is absent", async () => {
    waiting(folders[0]);
    await show();
    expect(proposedTextsStoneStore.getState().folders).toEqual([folders[0]]);
    const [tie] = place()?.ties ?? [];
    expect(tie).toMatchObject({ link: folders[0].link, says: "20 texts wait for you" });

    // With desktop River active: leads straight to the folder's stone without opening Settings.
    act(() => tie.run?.());
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
    expect(requestedNodeStore.getState().link).toBe(folders[0].link);
    expect(askedTextsStore.getState().folder).toBeNull();
    expect(settingsUiStore.getState().reveal).toBeNull();

    // refreshTexts() triggers an immediate re-read without waiting 60 s.
    waiting(folders[0], folders[1]);
    await act(async () => {
      await refreshTexts();
    });
    expect(proposedTextsStoneStore.getState().folders).toEqual([folders[0], folders[1]]);

    // An out-of-order slower poll never overwrites a newer refreshTexts() result.
    let resolveStale:
      | ((value: { folders: typeof folders; elsewhere: number; unread: string[] }) => void)
      | null = null;
    vi.mocked(proposedTextFolders).mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveStale = resolve;
        }),
    );
    const staleCall = refreshTexts();
    waiting(folders[0]);
    await act(async () => {
      await refreshTexts();
    });
    expect(proposedTextsStoneStore.getState().folders).toEqual([folders[0]]);
    await act(async () => {
      resolveStale?.({ folders: [folders[0], folders[1]], elsewhere: 0, unread: [] });
      await staleCall;
    });
    expect(proposedTextsStoneStore.getState().folders).toEqual([folders[0]]);

    // Without the River: falls back cleanly to Settings › Local socket.
    riverFailureStore.getState().setFailed(true);
    primaryViewStore.setState({ view: "inbox" });
    act(() => tie.run?.());
    expect(primaryViewStore.getState().view).toBe("settings");
    expect(askedTextsStore.getState().folder).toBe("m-study");
    expect(settingsUiStore.getState().reveal).toMatchObject({
      section: "local-api",
      focusId: "proposed-texts-m-study",
    });
  });

  it("say whose they are where several drives have some", async () => {
    waiting(...folders);
    await show();
    expect(place()?.ties.map(({ says }) => says)).toEqual([
      "20 texts wait for you in tgdrive",
      "3 texts wait for you in neuradrive",
    ]);
  });

  it("are asked for again each minute, though the place is not shown", async () => {
    showPlaces([]);
    await show();
    expect(place()?.ties).toEqual([]);
    waiting(folders[0]);
    await later(60_000);
    expect(proposedTextFolders).toHaveBeenCalledTimes(2);
    expect(place()?.ties).toHaveLength(1);
  });

  it("are not asked for on a phone, which has no way to decide them", async () => {
    const held = platformStore.getState();
    platformStore.setState({ disclosure: { kind: "ios" } as never });
    await show();
    expect(proposedTextFolders).not.toHaveBeenCalled();
    expect(place()?.face.note).toBe(SEEN_NOTE);
    platformStore.setState(held);
  });

  it("that could not be read are named, and a build without them is none", async () => {
    vi.mocked(proposedTextFolders).mockResolvedValue({
      folders: [],
      elsewhere: 0,
      unread: ["neuradrive"],
    });
    await show();
    expect(place()?.face.note).toContain("Not checked now: proposed texts.");
    vi.mocked(proposedTextFolders).mockRejectedValue({ code: "unsupported", message: "none" });
    await later(60_000);
    expect(place()?.face.note).toBe(SEEN_NOTE);
  });
});

describe("NotificationsPlace", () => {
  it("marks one seen, then all, and changes nothing but what is new", async () => {
    const port = placesPort([], docFixture());
    render(<NotificationsPlace kept={port} />);
    await later(0);
    expect(place()?.reading).toMatchObject({ tone: "fresh", text: "2 new", onlyFresh: true });
    const before = place()?.face.rows.map(({ id }) => id);

    await act(async () => {
      expect(await place()?.face.rows[0].acts?.[0].run()).toBeNull();
    });
    expect(place()?.reading.text).toBe("1 new");
    expect(rows()?.map(([, fresh]) => fresh)).toEqual([false, true]);
    expect(place()?.face.rows[0].acts).toEqual([]);

    await act(async () => {
      await place()?.face.acts[0].run();
    });
    expect(place()?.reading).toMatchObject({ tone: "quiet", text: "All seen" });
    expect(place()?.face.rows.map(({ id }) => id)).toEqual(before);
    expect(place()?.face.acts[0].off).toBe("Everything here is seen.");
    expect(
      port.changes.map((change) => (change as PlacesChange & { kind: "see" }).notices),
    ).toEqual([["approval:a1"], ["approval:a2"]]);
  });

  it("lets a notice go with its cause, and tells a new one", async () => {
    render(<NotificationsPlace kept={placesPort([], docFixture())} />);
    await later(0);
    await act(async () => {
      await place()?.face.acts[0].run();
    });
    act(() => approve([]));
    expect(rows()).toEqual([]);
    expect(place()?.reading.text).toBe("All seen");
    act(() => approve([approval("a1", "s1")]));
    expect(rows()).toEqual([["An agent asks: ask a1", false]]);
    act(() => approve([approval("a1", "s1"), approval("a3", "s3")]));
    expect(place()?.reading.text).toBe("1 new");
  });

  it("says the number of changes that the Changes stone says: without one decided here, with one nobody confirmed", async () => {
    const change = (proposalId: string) =>
      ({
        proposalId,
        revision: "1",
        status: "open",
        domain: "tgdrive",
        madeAtMs: 1,
      }) as WireProposalVm;
    const entries = ["p1", "p2", "p3"].map(change);
    vi.mocked(wireProposalsSubscribe).mockImplementation(async (hear) => {
      hear({ entries });
      return "changes";
    });
    render(<NotificationsPlace kept={placesPort([], docFixture())} />);
    await later(0);
    const says = () => rows()?.map(([title]) => title);
    expect(says()).toContain("3 changes wait for you");
    const answer = (confirmed: "yes" | "coming") => ({ decision: "approve" as const, confirmed });
    act(() =>
      proposedChangesStore.setState({
        decided: { "p1/1": answer("yes"), "p2/1": answer("coming") },
      }),
    );
    expect(says()).toContain("2 changes wait for you");
    expect(
      waiting({
        proposals: { value: { entries }, failed: null },
        answers: proposedChangesStore.getState(),
      }),
    ).toHaveLength(2);
    act(() => resetChangesForTest());
  });

  it("answers a sentence when keeper would not keep it", async () => {
    const port = placesPort([], docFixture());
    const kept = {
      doc: port.doc,
      change: () => Promise.reject({ code: "internal", message: "The settings are locked." }),
    };
    render(<NotificationsPlace kept={kept} />);
    await later(0);
    await act(async () => {
      expect(await place()?.face.acts[0].run()).toBe("The settings are locked.");
    });
    expect(place()?.reading.text).toBe("2 new");
  });

  it("calls nothing new before what was seen is known", async () => {
    render(<NotificationsPlace kept={placesPort([], null)} />);
    await later(0);
    expect(place()?.reading).toMatchObject({ tone: "quiet", text: "2 notices" });
    expect(place()?.face.acts[0].off).toBe("keeper has not read what you have seen.");
  });

  it("does not say All seen of what it could not read", async () => {
    vi.mocked(agentApprovalsSubscribe).mockRejectedValue({ code: "internal", message: "Locked." });
    vi.mocked(filesSyncOverview).mockRejectedValue(new Error("no answer"));
    render(<NotificationsPlace kept={placesPort([], docFixture())} />);
    await later(0);
    expect(place()?.reading).toMatchObject({ tone: "warn", text: "Not checked" });
    expect(place()?.face.note).toBe(`${SEEN_NOTE} Not checked now: sync, agents.`);
    expect(place()?.face.empty).toBe("Nothing that was read needs you.");
  });

  it("tells of the messages that wait for Send, and says when it could not read them", async () => {
    drafted(async () => ({ revision: 1, drafts: [{ id: "d1", atMs: 5, room: "x" }] }));
    const { unmount } = render(<NotificationsPlace kept={placesPort([], docFixture())} />);
    await later(0);
    act(() => approve([]));
    expect(rows()).toEqual([["1 message waits for you to send", true]]);
    unmount();
    resetDraftedForTest();
    drafted(async () => {
      throw { code: "UNAVAILABLE", reason: "x", message: "Not attached.", retryable: true };
    });
    render(<NotificationsPlace kept={placesPort([], docFixture())} />);
    await later(0);
    act(() => approve([]));
    expect(place()?.face.note).toBe(`${SEEN_NOTE} Not checked now: drafted messages.`);
  });

  it("lets a failed job go once its day is over, with no word of anybody", async () => {
    const hour = 60 * 60_000;
    const failed = {
      id: "j1",
      kind: "files.extract",
      state: "failed",
      endedAtMs: Date.now() - 23 * hour,
      updatedAtMs: Date.now() - 23 * hour,
      failure: null,
    } as JobVm;
    vi.mocked(jobsSubscribe).mockImplementation(async (hear) => {
      const heard = { freshness: "current" as const, asOfMs: Date.now(), pending: [] };
      hear({ domains: [{ domain: "alpha", jobs: [failed], ...heard }] });
      return "jobs";
    });
    // Its flag is out of sight, so no other read draws the list again.
    showPlaces([]);
    render(<NotificationsPlace kept={placesPort([], docFixture())} />);
    await later(0);
    act(() => approve([]));
    expect(rows()).toEqual([["Reading files failed", true]]);
    await later(hour + 1);
    expect(rows()).toEqual([]);
  });

  it("shares one read of the drives with the Sync place", async () => {
    render(
      <>
        <SyncPlace />
        <NotificationsPlace kept={placesPort([], docFixture())} />
      </>,
    );
    await later(0);
    expect(filesSyncOverview).toHaveBeenCalledTimes(1);
    expect(jobsSubscribe).toHaveBeenCalledTimes(1);
    expect(syncSignal.get().vm?.domains).toHaveLength(1);
  });

  it("shows a live unencrypted-disk notice from Rust, marks it seen, and drops it when cleared (E08-REQ-02)", async () => {
    render(<NotificationsPlace kept={placesPort([], docFixture())} />);
    await later(0);
    act(() => approve([]));
    expect(rows()).toEqual([]);

    act(() => {
      diskEncryptionNoticeStore.setState(
        {
          notice: {
            id: "disk-encryption:1",
            title: "This disk is not encrypted",
            detail: "Turn on FileVault in System Settings to protect keeper's files at rest.",
          },
          shownId: "disk-encryption:1",
        },
        true,
      );
    });
    expect(rows()).toEqual([["This disk is not encrypted", true]]);
    expect(place()?.reading).toMatchObject({ tone: "fresh", text: "1 new" });

    await act(async () => {
      await place()?.face.rows[0].acts?.[0].run();
    });
    expect(rows()).toEqual([["This disk is not encrypted", false]]);

    act(() => {
      resetDiskEncryptionNoticeForTest();
    });
    expect(rows()).toEqual([]);
  });

  it("tells a recording that ended while the window was open, once, for as long as it is", async () => {
    const live = { ...IDLE_RECORDING_STATUS, outputPath: "/rec/2026-12-22 call" };
    vi.mocked(recordingStatus).mockResolvedValue({ ...live, state: "recording" });
    vi.mocked(recordingSessionMeta).mockResolvedValue({ title: "Tuesday call" } as never);
    const kept = placesPort([], docFixture());
    const { unmount } = render(<NotificationsPlace kept={kept} />);
    await later(0);
    act(() => approve([]));
    expect(rows()).toEqual([]);
    vi.mocked(recordingStatus).mockResolvedValue({ ...live, state: "finalized" });
    await later(10_000);
    expect(rows()).toEqual([["Tuesday call was saved", true]]);
    expect(place()?.face.rows[0].atMs).toBeGreaterThan(0);
    // The session was put away, and the person left the map and came back.
    vi.mocked(recordingStatus).mockResolvedValue(IDLE_RECORDING_STATUS);
    unmount();
    render(<NotificationsPlace kept={kept} />);
    await later(0);
    act(() => approve([]));
    expect(rows()).toEqual([["Tuesday call was saved", true]]);
  });
});

it("hears of a recording that broke whatever the map shows, also while it is quiet", async () => {
  showPlaces([]);
  const over = keepQuiet();
  const heard = vi.fn();
  vi.mocked(recordingStatus).mockResolvedValue({ ...IDLE_RECORDING_STATUS, state: "recording" });
  const off = recordingsSignal.subscribe(heard);
  await later(5_000);
  vi.mocked(recordingStatus).mockResolvedValue({
    ...IDLE_RECORDING_STATUS,
    state: "failed",
    error: "The disk is full.",
  });
  await later(5_000);
  expect(recordingsSignal.get()[0]).toMatchObject({
    saved: false,
    sentence: "The disk is full.",
  });
  expect(heard).toHaveBeenCalled();
  off();
  over();
});
