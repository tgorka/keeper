/**
 * New window (journey E02 S4; E02-REQ-32, E02-REQ-35): native, the shell opens the node's own window
 * at its `keeper://view/journey?focus=…` link; in the Web UI (the extension API present), a new tab
 * of the extension page carries the link and no shell command is invoked; a refusal is logged.
 */
import { invoke } from "@tauri-apps/api/core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { journeyOpenWindow } from "@/lib/ipc/client";
import { viewLink } from "@/lib/links/keeper-link";
import {
  canOpenWindow,
  extensionApi,
  journeyViewLink,
  openFileWindow,
  openNodeWindow,
} from "./new-window";

const logged = vi.hoisted(() => vi.fn());
vi.mock("@/lib/failure", () => ({ logFailure: () => logged }));
vi.mock("@tauri-apps/api/core", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@tauri-apps/api/core")>()),
  invoke: vi.fn(),
}));

const JOURNAL = { link: "keeper://d/tgdrive/node/n-journal", title: "Journal" };
const VIEW_LINK = "keeper://view/journey?focus=keeper%3A%2F%2Fd%2Ftgdrive%2Fnode%2Fn-journal";

function chrome(create: (properties: { url: string }) => unknown) {
  return {
    chrome: {
      tabs: { create: vi.fn(create) },
      runtime: { getURL: vi.fn((path: string) => `chrome-extension://keeper-id/${path}`) },
    },
  };
}

beforeEach(() => {
  vi.mocked(invoke).mockReset();
  logged.mockReset();
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe("the view link", () => {
  it("is the journey view focused on the node's own link", () => {
    expect(journeyViewLink(JOURNAL.link)).toBe(VIEW_LINK);
    expect(journeyViewLink(JOURNAL.link)).toBe(viewLink("journey", JOURNAL.link));
  });
});

describe("native (E02-REQ-32)", () => {
  it("asks the shell to open the node's window with its view link and title", async () => {
    vi.mocked(invoke).mockResolvedValue("opened");
    await openNodeWindow(JOURNAL, journeyOpenWindow, {});
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith("journey_open_window", {
      link: VIEW_LINK,
      title: "Journal",
    });
  });

  it("asks the shell to open a standalone file window with mode=file (0.14.2 E04-REQ-01)", async () => {
    vi.mocked(invoke).mockResolvedValue("opened");
    await openFileWindow(JOURNAL, journeyOpenWindow);
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith("journey_open_window", {
      link: VIEW_LINK,
      title: "Journal",
      mode: "file",
    });
  });

  it("logs a refusal and throws nothing", async () => {
    const refused = {
      code: "INVALID_ARGUMENT",
      reason: "not_a_journey_link",
      message: "this link does not open a node of the river map",
      retryable: false,
    };
    vi.mocked(invoke).mockRejectedValue(refused);
    await expect(openNodeWindow(JOURNAL, journeyOpenWindow, {})).resolves.toBeUndefined();
    expect(logged).toHaveBeenCalledWith(refused);
  });
});

describe("the Web UI (E02-REQ-35)", () => {
  it("opens a tab of the extension page at the view link and invokes no shell command", async () => {
    const scope = chrome(() => Promise.resolve({ id: 7 }));
    await openNodeWindow(JOURNAL, journeyOpenWindow, scope);
    expect(scope.chrome.runtime.getURL).toHaveBeenCalledWith("index.html");
    expect(scope.chrome.tabs.create).toHaveBeenCalledTimes(1);
    expect(scope.chrome.tabs.create).toHaveBeenCalledWith({
      url: `chrome-extension://keeper-id/index.html?link=${encodeURIComponent(VIEW_LINK)}`,
    });
    expect(invoke).not.toHaveBeenCalled();
  });

  it("logs a rejected create", async () => {
    const scope = chrome(() => Promise.reject(new Error("tabs refused")));
    await openNodeWindow(JOURNAL, journeyOpenWindow, scope);
    expect(logged).toHaveBeenCalledTimes(1);
    expect(invoke).not.toHaveBeenCalled();
  });

  it("reads the global extension API when no scope is given", async () => {
    const scope = chrome(() => undefined);
    vi.stubGlobal("chrome", scope.chrome);
    try {
      await openNodeWindow(JOURNAL, journeyOpenWindow);
      expect(scope.chrome.tabs.create).toHaveBeenCalledTimes(1);
      expect(invoke).not.toHaveBeenCalled();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("is only the extension API with both tabs.create and runtime.getURL", () => {
    expect(extensionApi({})).toBeNull();
    expect(extensionApi(null)).toBeNull();
    expect(extensionApi({ chrome: { runtime: { getURL: () => "" } } })).toBeNull();
    expect(extensionApi({ chrome: { tabs: { create: () => {} }, runtime: {} } })).toBeNull();
    expect(extensionApi(chrome(() => undefined))).not.toBeNull();
  });

  it("offers New window only where a tab or the shell's window can open", async () => {
    expect(canOpenWindow(null, {})).toBe(false);
    expect(
      canOpenWindow(
        null,
        chrome(() => undefined),
      ),
    ).toBe(true);
    expect(canOpenWindow(journeyOpenWindow, {})).toBe(true);
    // No opener and no extension API: nothing is asked.
    await openNodeWindow(JOURNAL, null, {});
    expect(invoke).not.toHaveBeenCalled();
    expect(logged).not.toHaveBeenCalled();
  });
});
