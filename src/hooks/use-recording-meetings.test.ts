/** The recordings of this disk and the meetings the calendars know them by (D-69). */
import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { RecordingHitVm, RecordingsInDriveVm } from "@/lib/ipc/client";
import type { RecordingOf } from "@/lib/meetings";
import { useMeetingsOf } from "./use-recording-meetings";

const device = vi.hoisted(() => ({
  recordingsInDrives: vi.fn(),
  recordingDestinationProfiles: vi.fn(),
}));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  ...device,
}));
const readMeetings = vi.hoisted(() => vi.fn());
const tied = vi.hoisted(() => ({ look: undefined as ((domain: string) => unknown) | undefined }));
vi.mock("@/lib/meetings", () => ({
  readMeetings,
  onTied: (look: (domain: string) => unknown) => {
    tied.look = look;
    return () => {
      tied.look = undefined;
    };
  },
}));
const openKeeperLink = vi.hoisted(() => vi.fn(async (_: string) => true));
vi.mock("@/lib/links/open-link", () => ({ openKeeperLink }));

const FOLDER = "media/recordings/2026/2026-12-23 1002 planning-talk";
const drive = (domain: string): RecordingsInDriveVm => ({
  domain,
  drive: "main",
  profileId: `files-${domain}`,
  recordings: [
    {
      folder: FOLDER,
      folderId: `talk-${domain}`,
      mediaIds: [],
      sizeBytes: 1,
      title: null,
      recordedAt: null,
      changedMs: null,
      here: true,
    },
  ],
  total: 1,
  unread: false,
});
const hit = (sessionId: string, absolutePath: string) =>
  ({ sessionId, absolutePath }) as RecordingHitVm;
const meeting: RecordingOf = {
  at: { domain: "beta", server: "https://hq.example" },
  entry: "talk-beta",
  folder: FOLDER,
  meeting: {
    at: null,
    title: "Planning",
    when: null,
    node: "event-plan",
    edge: "tie-1",
    by_time: true,
    waiting: false,
  },
  offered: [],
};

beforeEach(() => {
  openKeeperLink.mockClear();
  readMeetings.mockReset().mockResolvedValue([{ at: meeting.at, recordings: [meeting] }]);
  device.recordingsInDrives.mockReset().mockResolvedValue([drive("alpha"), drive("beta")]);
  device.recordingDestinationProfiles.mockReset().mockResolvedValue(
    ["alpha", "beta"].map((domain) => ({
      id: `files-${domain}`,
      name: "main",
      recordingsRoot: `/home/ada/${domain}/media/recordings`,
      subfolder: "media/recordings",
    })),
  );
});

describe("the meetings of the Recordings view", () => {
  it("are those of the drive a recording lies in, and lead to the event's node", async () => {
    // The disk may spell a folder in other capitals than the drive does.
    const hits = ["alpha", "beta"].map((domain) =>
      hit(domain, `/home/ada/${domain}/${FOLDER.replace("media", "Media")}`),
    );
    const { result, rerender } = renderHook(({ list }) => useMeetingsOf(list), {
      initialProps: { list: hits },
    });
    await waitFor(() => expect(result.current.size).toBe(1));
    expect(result.current.get("beta")?.title).toBe("Planning");
    result.current.get("beta")?.open();
    expect(openKeeperLink).toHaveBeenCalledWith("keeper://d/beta/node/event-plan");
    // The same list, whatever object it is, is asked about once.
    rerender({ list: [...hits] });
    expect(readMeetings).toHaveBeenCalledOnce();
    // Until something is tied or taken away.
    readMeetings.mockResolvedValue([]);
    act(() => void tied.look?.("beta"));
    await waitFor(() => expect(result.current.size).toBe(0));
  });

  it("are found by its id where the index has the other folder of a recording from elsewhere", async () => {
    const id = "outside.omi.one";
    const beta = drive("beta");
    beta.recordings[0].sessionId = id;
    device.recordingsInDrives.mockResolvedValue([drive("alpha"), beta]);
    const { result } = renderHook(() =>
      useMeetingsOf([hit(id, "/home/ada/beta/media/recordings/2026/an older copy")]),
    );
    await waitFor(() => expect(result.current.get(id)?.title).toBe("Planning"));
    const { result: elsewhere } = renderHook(() => useMeetingsOf([hit(id, "/home/ada/alpha/x")]));
    await waitFor(() => expect(readMeetings).toHaveBeenCalledTimes(2));
    expect(elsewhere.current.size).toBe(0);
  });

  it("asks no calendar where no drive keeps a recording", async () => {
    device.recordingsInDrives.mockResolvedValue([]);
    const { result } = renderHook(() => useMeetingsOf([hit("a", "/tmp/a")]));
    await waitFor(() => expect(device.recordingDestinationProfiles).toHaveBeenCalled());
    await Promise.resolve();
    expect([result.current.size, readMeetings.mock.calls.length]).toEqual([0, 0]);
  });
});
