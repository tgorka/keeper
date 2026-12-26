/** Where a feature's folders stand on the map, and that a change in a drive is heard. */
import { act, cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import { nodeLink } from "@/lib/links/keeper-link";
import { keepQuiet } from "@/lib/quiet";
import {
  CHANGED_WAIT_MS,
  type DriveFolder,
  findRecordingsFolders,
  findSessionsFolders,
  useDriveFolders,
} from "./drive-folders";

const files = vi.hoisted(() => ({
  filesReadonlyRoots: vi.fn(),
  filesReadonlyList: vi.fn(),
  filesRoles: vi.fn(),
  frontendErrorReport: vi.fn(async () => undefined),
}));
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  ...files,
}));

const folder = (path: string, node: string | null) => ({
  kind: "folder",
  name: path.split("/").pop(),
  path,
  node: node === null ? null : { id: node },
});

let node: string | null;
let ticks: Map<string, () => void>;
let stopped: number;
let seen: readonly DriveFolder[];
function Heard() {
  seen = useDriveFolders(findRecordingsFolders).folders;
  return null;
}
const pass = (ms: number) => act(() => vi.advanceTimersByTimeAsync(ms));

beforeEach(() => {
  vi.useFakeTimers();
  node = "r1";
  ticks = new Map();
  stopped = 0;
  files.filesReadonlyRoots.mockReset().mockResolvedValue([
    { domain: "tgdrive", drive: "main" },
    { domain: "neuradrive", drive: "main" },
    { domain: "makidrive", drive: "main" },
  ]);
  files.filesRoles.mockReset().mockImplementation(async (domain: string) => {
    if (domain === "tgdrive") return { notes: "", recordings: "40-media/recordings" };
    // Its whole top is recordings: that stone is the drive's own.
    if (domain === "neuradrive") return { recordings: "" };
    return {};
  });
  files.filesReadonlyList
    .mockReset()
    .mockImplementation(async (_: string, __: string, path: string) => ({
      editId: "files-tg",
      entries: path === "40-media" ? [folder("40-media/recordings", node)] : [],
    }));
  resetCoreClientForTest({
    call: async () => ({
      domains: ["tgdrive", "neuradrive", "makidrive", "left"].map((domain) => ({
        domain,
        server: "https://hq.example",
      })),
    }),
    watch: (_: string, input: { target: { domain: string } }, on: { onEvent(): void }) => {
      ticks.set(input.target.domain, on.onEvent);
      return {
        started: Promise.resolve(),
        stop: () => {
          stopped += 1;
        },
      };
    },
  } as unknown as CoreClient);
});
afterEach(() => {
  cleanup();
  resetCoreClientForTest();
  vi.useRealTimers();
});

describe("a feature's folders", () => {
  it("are the role's folder of each drive, by its node's link", async () => {
    render(<Heard />);
    await pass(0);
    expect(seen).toEqual([
      {
        domain: "tgdrive",
        drive: "main",
        path: "40-media/recordings",
        link: "keeper://d/tgdrive/node/r1",
        profileId: "files-tg",
      },
    ]);
    // Another role's folder is found the same way.
    files.filesRoles.mockResolvedValue({ sessions: "40-media/recordings", recordings: "x" });
    expect((await findSessionsFolders()).folders[0]).toMatchObject({
      domain: "tgdrive",
      link: "keeper://d/tgdrive/node/r1",
    });
    files.filesReadonlyRoots.mockClear();
    // Read once: nothing polls while nothing changed, and a drive with no such folder is no failure.
    await pass(120_000);
    expect(files.filesReadonlyRoots).not.toHaveBeenCalled();
    expect(files.frontendErrorReport).not.toHaveBeenCalled();
  });

  it("are read again when a drive's graph moves, a burst once, until the map is left", async () => {
    const { unmount } = render(<Heard />);
    await pass(0);
    expect([...ticks.keys()]).toEqual(["tgdrive", "neuradrive", "makidrive"]);
    node = "r2";
    ticks.get("tgdrive")?.();
    ticks.get("tgdrive")?.();
    await pass(CHANGED_WAIT_MS);
    expect(seen[0].link).toBe("keeper://d/tgdrive/node/r2");
    expect(files.filesReadonlyRoots).toHaveBeenCalledTimes(2);
    unmount();
    expect(stopped).toBe(3);
  });

  it("are read once after a quiet in which a drive moved, and not in it", async () => {
    render(<Heard />);
    await pass(0);
    const read = () => files.filesReadonlyRoots.mock.calls.length;
    const before = read();
    const over = keepQuiet();
    for (let i = 0; i < 4; i += 1) {
      ticks.get("tgdrive")?.();
      await pass(CHANGED_WAIT_MS);
    }
    expect(read()).toBe(before);
    node = "r2";
    act(over);
    await pass(0);
    expect(read()).toBe(before + 1);
    expect(seen[0]?.link).toBe(nodeLink("tgdrive", "r2"));
    await pass(CHANGED_WAIT_MS * 2);
    expect(read()).toBe(before + 1);
  });

  it("wait for a node that is not there yet, and keep what one drive had when another fails", async () => {
    node = null;
    files.filesRoles.mockImplementation(async (domain: string) => {
      if (domain === "makidrive") throw new Error("not bound yet");
      return domain === "tgdrive" ? { recordings: "40-media/recordings" } : {};
    });
    // The one that failed says so: that it has no such folder is not known.
    const { drives } = await findSessionsFolders();
    expect(drives.map(({ unread }) => unread)).toEqual([undefined, undefined, true]);
    render(<Heard />);
    await pass(0);
    expect(seen).toMatchObject([{ domain: "tgdrive", link: null }]);
    node = "r1";
    await pass(3_000);
    expect(seen).toMatchObject([{ link: "keeper://d/tgdrive/node/r1" }]);
  });
});
