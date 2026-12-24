import { act, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  agentsSessionsSubscribe: vi.fn(async () => "sessions"),
  agentsSessionsUnsubscribe: vi.fn(async () => undefined),
  frontendErrorReport: vi.fn(async () => undefined),
}));

import type { PlaceReading, PlaceSaid, PlaceVm } from "@/components/graph-journey/places/contract";
import { type AgentSessionRowVm, agentsSessionsSubscribe } from "@/lib/ipc/client";
import { agentSessionsStore } from "@/lib/stores/agent-sessions";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { ActivityPlace, type ActivityRead, activityVm } from "./activity";
import { publishedStore, publishPlace, showPlaces } from "./published";

const NOW = Date.UTC(2026, 11, 22, 12);
const MINUTE = 60_000;
const DAY = 24 * 60 * MINUTE;

function session(sessionId: string, over: Partial<AgentSessionRowVm> = {}): AgentSessionRowVm {
  return {
    database: "alpha",
    sessionId,
    title: "Harbor plan",
    titleWrite: { state: "settled" } as never,
    displayName: "Robin · Harbor plan",
    handle: `robin-${sessionId}`,
    createdAtMs: NOW - DAY,
    trust: "Trusted",
    instances: [],
    agentActor: "robin",
    agentName: "Robin",
    agentMark: "N",
    archived: false,
    lastActivityMs: NOW - MINUTE,
    attention: "working",
    choosesDrives: false,
    choosesModel: false,
    ...over,
  };
}

/** A module below, saying `text`; `alone` is what it says of one drive. */
function part(
  id: string,
  text: string,
  tone: PlaceReading["tone"] = "quiet",
  alone?: (domains: readonly string[]) => PlaceReading | null,
): PlaceVm {
  const face = { acts: [], rows: [], links: [], empty: "" };
  return {
    id,
    title: id[0].toUpperCase() + id.slice(1),
    icon: "job",
    cloth: "plum",
    folders: [],
    reading: { tone, text },
    face,
    ties: [],
    ...(alone && {
      within: (domains: readonly string[]): PlaceSaid | null => {
        const reading = alone(domains);
        return reading && { reading, face };
      },
    }),
  };
}

const vmOf = (over: Partial<ActivityRead> = {}) =>
  activityVm({
    agents: { value: [], failed: null },
    parts: [part("sync", "Up to date"), part("jobs", "None running")],
    ...over,
  });
const lines = (vm: Pick<PlaceVm, "face">) =>
  vm.face.rows.map(({ title, detail }) => [title, detail]);

describe("activityVm", () => {
  it("has a line for each module below it, then the agents at work (E05-REQ-03)", () => {
    const vm = vmOf({
      parts: [part("sync", "Up to date"), part("jobs", "1 job failed", "warn")],
      agents: {
        value: [
          session("1", { lastActivityMs: NOW - 2 * MINUTE }),
          session("2", { agentName: "Ferry", title: " " }),
          session("3", { attention: "doneUnread" }),
        ],
        failed: null,
      },
    });
    expect(lines(vm)).toEqual([
      ["Sync", "Up to date"],
      ["Jobs", "1 job failed"],
      ["Ferry", "Working on robin-2"],
      ["Robin", "Working on Harbor plan"],
    ]);
    expect(vm.face.rows[1]).toMatchObject({
      part: "jobs",
      tone: "warn",
      target: { to: "place", id: "jobs" },
    });
    expect(vm.reading).toMatchObject({ tone: "warn", text: "1 job failed" });
  });

  it("says what runs when nothing needs the person", () => {
    const agents = { value: [session("1"), session("2")], failed: null };
    const parts = [part("sync", "Sending 1 file", "live"), part("jobs", "1 job running", "live")];
    expect(vmOf({ agents, parts }).reading).toMatchObject({
      tone: "live",
      text: "2 agents working",
    });
    expect(vmOf({ parts }).reading).toMatchObject({ tone: "live", text: "1 job running" });
    expect(vmOf({ parts: parts.slice(0, 1) }).reading.text).toBe("Sending 1 file");
    expect(vmOf().reading).toMatchObject({ tone: "quiet", text: "Quiet" });
  });

  it("is not quiet while a drive needs the person, and leaves what is new to Notifications", () => {
    const conflict = part("sync", "1 conflict", "warn");
    expect(vmOf({ parts: [conflict, part("jobs", "None running")] }).reading).toMatchObject({
      tone: "warn",
      text: "1 conflict",
    });
    expect(vmOf({ parts: [part("notifications", "2 new", "fresh")] }).reading.text).toBe("Quiet");
  });

  it("is never quiet about what it could not read, or does not know yet", () => {
    const failed = { value: null, failed: "The agents could not be read." };
    const vm = vmOf({ agents: failed });
    expect(vm.reading).toMatchObject({ tone: "warn", text: "Not checked" });
    expect(vm.face.lead).toBe("The agents could not be read.");
    expect(vmOf({ parts: [part("jobs", "Not checked", "warn")] }).reading.text).toBe("Not checked");
    expect(vmOf({ agents: { value: null, failed: null } }).reading.text).toBe("Checking");
    const asJobs = (reading: Partial<PlaceReading>) => {
      const jobs = part("jobs", "Loading");
      return vmOf({ parts: [{ ...jobs, reading: { ...jobs.reading, ...reading } }] }).reading;
    };
    expect(asJobs({ unknown: "yet" }).text).toBe("Checking");
    // Sync has no line before its first answer: that it is missing is not that it is in step.
    expect(vmOf({ parts: [part("jobs", "None running")], waits: true }).reading.text).toBe(
      "Checking",
    );
    // What nobody can know now is told with its age, not as quiet (E05-REQ-06).
    expect(asJobs({ text: "Last heard 2 hours ago", unknown: "now" }).text).toBe(
      "Last heard 2 hours ago",
    );
  });

  it("says on one drive's node what each says of that drive (E05-REQ-07)", () => {
    const vm = vmOf({
      parts: [
        part("sync", "1 conflict", "warn", (domains) =>
          domains.includes("beta")
            ? { tone: "warn", text: "1 conflict" }
            : { tone: "quiet", text: "Up to date" },
        ),
        part("devices", "Processor 34%", "quiet", () => null),
      ],
      agents: { value: [session("1"), session("2", { database: "beta" })], failed: null },
    });
    expect(vm.reading.text).toBe("1 conflict");
    const alone = vm.within?.(["alpha"]) as PlaceSaid;
    // Alpha has no node of it, so its line leads where the feature stands.
    expect(alone.face.rows[0].target).toEqual({ to: "place", id: "sync", own: true });
    expect(lines(alone)).toEqual([
      ["Sync", "Up to date"],
      ["Robin", "Working on Harbor plan"],
    ]);
    expect(alone.reading.text).toBe("1 agent working");
    expect(JSON.stringify(alone)).not.toContain("beta");
  });
});

it("leads to the module's own stone where its node does not say what the line says", () => {
  const folders = ["keeper://d/alpha/node/a-sync"];
  const conflict = part("sync", "1 conflict", "warn", (domains) =>
    domains.includes("beta")
      ? { tone: "warn", text: "1 conflict" }
      : { tone: "quiet", text: "Up to date" },
  );
  const vm = vmOf({ parts: [{ ...conflict, folders }] });
  const target = (...domains: string[]) => vm.within?.(domains)?.face.rows[0].target;
  // Beta has the conflict and no node of Sync: alpha's would say that all is well.
  expect(target("alpha", "beta")).toEqual({ to: "place", id: "sync", own: true });
  expect(target("alpha")).toEqual({ to: "node", link: folders[0] });
});

it("leads from a drive's node to the module's node there, which says the same", () => {
  const folders = ["keeper://d/alphabet/node/x", "keeper://d/alpha/node/a-jobs"];
  const vm = vmOf({ parts: [{ ...part("jobs", "None running"), folders }] });
  expect(vm.face.rows[0].target).toEqual({ to: "place", id: "jobs" });
  expect(vm.within?.(["alpha"])?.face.rows[0]).toMatchObject({
    part: "jobs",
    target: { to: "node", link: folders[1] },
  });
});

describe("ActivityPlace", () => {
  const place = () => publishedStore.getState().places.find(({ id }) => id === "activity");
  const later = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));

  beforeEach(() => {
    vi.useFakeTimers({ now: NOW });
    publishedStore.setState({ places: [] });
    vi.mocked(agentsSessionsSubscribe)
      .mockReset()
      .mockImplementation(async (hear) => {
        hear({ ops: [{ op: "reset", rows: [session("1")] }], total: 1 });
        return "sessions";
      });
    agentSessionsStore.setState({ rows: [], loaded: false, error: null });
    showPlaces(["activity"]);
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("lists what the modules publish, in the order of a drive's shape, as it changes", async () => {
    const said = vi.fn();
    const leave = publishedStore.subscribe(said);
    const { unmount } = render(<ActivityPlace at={[]} />);
    act(() => {
      publishPlace("jobs", part("jobs", "None running"));
      publishPlace("sync", part("sync", "Up to date"));
      publishPlace("messages", part("messages", "3 unread", "fresh"));
    });
    await later(0);
    expect(place()?.face.rows.map(({ id }) => id)).toEqual([
      "part:sync",
      "part:jobs",
      "agent:alpha:1",
    ]);
    act(() => publishPlace("jobs", part("jobs", "1 job failed", "warn")));
    expect(place()?.reading.text).toBe("1 job failed");
    const before = place();
    said.mockClear();
    act(() => publishPlace("messages", part("messages", "4 unread", "fresh")));
    // Another feature's news is no news here, and its own place wakes nothing up again.
    expect(place()).toBe(before);
    expect(said).toHaveBeenCalledTimes(1);
    unmount();
    expect(place()).toBeUndefined();
    leave();
  });

  it("opens the conversation of an agent", async () => {
    render(<ActivityPlace at={[]} />);
    await later(0);
    const target = place()?.face.rows.find(({ id }) => id === "agent:alpha:1")?.target;
    if (target?.to !== "elsewhere") throw new Error("an agent does not leave the map");
    act(() => target.run());
    expect(primaryViewStore.getState().view).toBe("agents");
    expect(agentSessionsStore.getState().selected).toEqual({ database: "alpha", sessionId: "1" });
  });
});
