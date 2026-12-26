import { act, render, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

const heard = vi.hoisted(() => ({ changed: null as (() => void) | null, stopped: 0 }));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  keeperWindows: vi.fn(),
  keeperWindowShow: vi.fn(),
  listenKeeperWindowsChanged: vi.fn(async (changed: () => void) => {
    heard.changed = changed;
    return () => {
      heard.stopped += 1;
    };
  }),
  frontendErrorReport: vi.fn(async () => undefined),
}));
vi.mock("sonner", () => ({ toast: Object.assign(vi.fn(), { error: vi.fn() }) }));

import { toast } from "sonner";
import { keeperWindowShow, keeperWindows } from "@/lib/ipc/client";
import type { KeeperWindowVm } from "@/lib/ipc/gen/KeeperWindowVm";
import { platformStore } from "@/lib/stores/platform";
import { publishedStore } from "./published";
import { WindowsPlace, windowsVm } from "./windows";

const BRIEF = "keeper://d/neuradrive/node/n-brief";
const windowOf = (label: string, over: Partial<KeeperWindowVm> = {}): KeeperWindowVm => ({
  label,
  kind: "file",
  title: "Harbor project brief",
  link: BRIEF,
  focused: false,
  ...over,
});
const MAIN = windowOf("main", { kind: "main", title: "keeper", link: null, focused: true });

describe("windowsVm", () => {
  it("reads as the windows are", () => {
    expect(windowsVm({ value: null, failed: null }).reading).toMatchObject({
      text: "Loading",
      unknown: "yet",
    });
    expect(windowsVm({ value: [MAIN], failed: null }).reading).toMatchObject({
      tone: "quiet",
      text: "Only this one",
    });
    expect(windowsVm({ value: [MAIN, windowOf("a")], failed: null }).reading).toMatchObject({
      tone: "live",
      text: "2 open",
    });
    expect(windowsVm({ value: null, failed: "Not read." })).toMatchObject({
      reading: { tone: "warn", text: "Not checked" },
      face: { lead: "Not read.", rows: [] },
    });
  });

  it("ties each file that is open to its windows once", () => {
    const windows = [
      MAIN,
      windowOf("a"),
      windowOf("b"),
      windowOf("messages", { kind: "messages", title: "Team", link: null }),
      windowOf("note", { kind: "note", link: null }),
    ];
    const vm = windowsVm({ value: windows, failed: null });
    expect(vm.ties).toEqual([{ link: BRIEF, verb: "Open in a window", run: expect.any(Function) }]);
    expect(vm.face.links).toHaveLength(1);
    expect(vm.face.rows.map(({ detail }) => detail)).toEqual([
      "This window",
      "File",
      "File",
      "Messages",
      "Note",
    ]);
  });
});

describe("WindowsPlace", () => {
  const place = () => publishedStore.getState().places.find(({ id }) => id === "windows");

  beforeEach(() => {
    heard.stopped = 0;
    platformStore.setState({ disclosure: null });
    vi.mocked(keeperWindows)
      .mockReset()
      .mockResolvedValue([MAIN, windowOf("a")]);
    vi.mocked(keeperWindowShow).mockReset();
    vi.mocked(toast).mockClear();
  });

  it("follows keeper's windows, and stops when it leaves", async () => {
    const { unmount } = render(<WindowsPlace />);
    await waitFor(() => expect(place()?.reading.text).toBe("2 open"));
    vi.mocked(keeperWindows).mockResolvedValue([MAIN]);
    act(() => heard.changed?.());
    await waitFor(() => expect(place()?.reading.text).toBe("Only this one"));
    unmount();
    expect(place()).toBeUndefined();
    expect(heard.stopped).toBe(1);
  });

  it("brings a window to the front, and says when it is gone", async () => {
    render(<WindowsPlace />);
    await waitFor(() => expect(place()?.reading.text).toBe("2 open"));
    const target = place()?.face.rows[1].target;
    if (target?.to !== "elsewhere") throw new Error("a window's row leads to the window");
    vi.mocked(keeperWindowShow).mockResolvedValueOnce(true);
    act(() => target.run());
    await waitFor(() => expect(keeperWindowShow).toHaveBeenCalledWith("a"));
    expect(toast).not.toHaveBeenCalled();
    vi.mocked(keeperWindowShow).mockResolvedValueOnce(false);
    vi.mocked(keeperWindows).mockResolvedValue([MAIN]);
    act(() => target.run());
    await waitFor(() => expect(toast).toHaveBeenCalledWith("That window is closed."));
    await waitFor(() => expect(place()?.face.rows).toHaveLength(1));
  });

  it("leads from what is open in a window to that window", async () => {
    vi.mocked(keeperWindowShow).mockResolvedValue(true);
    render(<WindowsPlace />);
    await waitFor(() => expect(place()?.ties).toHaveLength(1));
    act(() => place()?.ties[0].run?.());
    await waitFor(() => expect(keeperWindowShow).toHaveBeenCalledWith("a"));
  });

  it("says nothing new when only the focus moved", async () => {
    render(<WindowsPlace />);
    await waitFor(() => expect(place()?.reading.text).toBe("2 open"));
    const before = place();
    vi.mocked(keeperWindows).mockClear();
    vi.mocked(keeperWindows).mockResolvedValue([
      { ...MAIN, focused: false },
      windowOf("a", { focused: true }),
    ]);
    await act(async () => heard.changed?.());
    expect(keeperWindows).toHaveBeenCalledTimes(1);
    expect(place()).toBe(before);
  });

  it("has no place on a phone, and asks it nothing", async () => {
    platformStore.setState({
      disclosure: { heading: "On this iPhone", lines: [], docsUrl: "", docsLabel: "" },
    });
    render(<WindowsPlace />);
    await act(async () => {});
    expect(keeperWindows).not.toHaveBeenCalled();
    expect(place()).toBeUndefined();
  });
});
