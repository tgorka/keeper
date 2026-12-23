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
  frontendErrorReport: vi.fn(async () => undefined),
}));

import type { PlacesChange } from "@/components/graph-journey/places/contract";
import { IDLE_RECORDING_STATUS } from "@/hooks/use-recording-session";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import {
  type AgentApprovalVm,
  agentApprovalsSubscribe,
  filesSyncOverview,
  jobsSubscribe,
  recordingSessionMeta,
  recordingStatus,
  wireProposalsSubscribe,
} from "@/lib/ipc/client";
import { resetDraftedForTest } from "@/lib/stores/proposed-drafts";
import { domainFixture, overviewFixture } from "@/test/drives-sync-fixture";
import { docFixture, placesPort } from "../../../dev/river-places-fixture";
import { NotificationsPlace, SEEN_NOTE } from "./notifications";
import { publishedStore, showPlaces } from "./published";
import { syncSignal } from "./signals";
import { SyncPlace } from "./sync";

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
  vi.mocked(recordingStatus).mockReset().mockResolvedValue(IDLE_RECORDING_STATUS);
  vi.mocked(recordingSessionMeta).mockReset();
  resetDraftedForTest();
  drafted(async () => ({ revision: 1, drafts: [] }));
  showPlaces(["notifications"]);
});
afterEach(() => {
  resetDraftedForTest();
  resetCoreClientForTest();
  vi.useRealTimers();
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
