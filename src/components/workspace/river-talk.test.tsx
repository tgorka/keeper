/** The conversation beside the stone: whom it talks to, what about, and its microphone. */
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { pinnedCompanionStore } from "@/lib/stores/pinned-companion";
import { platformStore } from "@/lib/stores/platform";

const jsdomWindow = (globalThis as { jsdom?: { window: Window } }).jsdom?.window;
if (
  typeof window !== "undefined" &&
  typeof window.localStorage?.getItem !== "function" &&
  jsdomWindow?.localStorage
) {
  Object.defineProperty(window, "localStorage", {
    configurable: true,
    value: jsdomWindow.localStorage,
  });
}

const call = vi.hoisted(() => vi.fn());
vi.mock("@/lib/core", async (original) => ({
  ...(await original<typeof import("@/lib/core")>()),
  coreClient: () => ({ call }),
}));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  companionOpen: vi.fn(async () => true),
}));
vi.mock("@/components/voice/dictation-sound", async (original) => ({
  ...(await original<typeof import("@/components/voice/dictation-sound")>()),
  dictationCapture: () => capture,
}));

import { resetFileConversationsForTest } from "./file-conversation-storage";
import { RiverTalk } from "./river-talk";

const BOX = { left: 0, top: 0, width: 340, height: 500 };
const WALK = { title: "Harbor walk", link: "keeper://d/tgdrive/node/f-1" };
const capture = vi.fn(() => new Promise<never>(() => {}));

const thread = (id: string, title: string) => ({
  id,
  title,
  state: "idle",
  saved: null,
  project: { id: "p", key: "env/p", title: "Harbor", folder: "/harbor" },
});
const answers: Record<string, unknown> = {};

function linux(on: boolean) {
  const { desktop } = platformStore.getState();
  platformStore.setState({
    desktop: on ? ({ ...desktop, chord: "linux" } as typeof desktop) : undefined,
  });
}

beforeEach(() => {
  linux(true);
  window.localStorage.clear();
  resetFileConversationsForTest();
  pinnedCompanionStore.setState({
    pinned: { label: "Nixi", threadId: "t-nixi", environmentId: null },
    hydrated: true,
  } as never);
  Object.assign(answers, {
    "companion.status": { enabled: true, connected: true, reason: null, sentence: "" },
    "companion.settings": {},
    "companion.threads": { rows: [thread("t-nixi", "Nixi"), thread("t-other", "Harbor plan")] },
  });
  call.mockImplementation((op: string) =>
    op in answers ? Promise.resolve(answers[op]) : new Promise(() => {}),
  );
});
afterEach(() => {
  linux(false);
  vi.clearAllMocks();
  pinnedCompanionStore.setState({ pinned: null, hydrated: false });
});

const panel = (more: Partial<Parameters<typeof RiverTalk>[0]> = {}) => (
  <RiverTalk
    bounds={BOX}
    subject={WALK}
    onSubjectRemoved={() => {}}
    dictate={0}
    asked={1}
    onFold={() => {}}
    {...more}
  />
);

describe("the conversation beside the stone", () => {
  it("opens the pinned conversation, ready to write in, about what is before the person", async () => {
    render(panel());
    expect(await screen.findByTestId("companion-chat")).toHaveAttribute("data-thread-id", "t-nixi");
    expect(screen.getByTestId("companion-chat-subject")).toHaveTextContent("About: Harbor walk");
    await waitFor(() => expect(screen.getByTestId("companion-chat-input")).toHaveFocus());
  });

  it("keeps the conversation chosen for the map", async () => {
    const { unmount } = render(panel());
    fireEvent.click(await screen.findByRole("button", { name: "Change conversation" }));
    fireEvent.click(screen.getByRole("button", { name: /Harbor plan/ }));
    await waitFor(() =>
      expect(screen.getByTestId("companion-chat")).toHaveAttribute("data-thread-id", "t-other"),
    );
    unmount();
    render(panel());
    expect(await screen.findByTestId("companion-chat")).toHaveAttribute(
      "data-thread-id",
      "t-other",
    );
  });

  it("puts a file's comments into the draft once, and never sends them", async () => {
    const done = vi.fn();
    render(panel({ draft: { id: "c-1", text: "Line 3: which pier?", done } }));
    await waitFor(() => expect(done).toHaveBeenCalledWith(null));
    expect(screen.getByTestId("companion-chat-input")).toHaveValue("Line 3: which pier?");
    expect(call).not.toHaveBeenCalledWith("companion.send", expect.anything());
  });

  it("says why comments could not be put in, so that whoever sent them keeps them", async () => {
    pinnedCompanionStore.setState({ pinned: null, hydrated: true } as never);
    Object.assign(answers, { "companion.threads": { rows: [] } });
    const nobody = vi.fn();
    const { unmount } = render(panel({ draft: { id: "c-1", text: "Which pier?", done: nobody } }));
    await waitFor(() => expect(nobody).toHaveBeenCalledWith(expect.stringContaining("Choose")));
    unmount();
    answers["companion.status"] = { enabled: true, connected: false, reason: "off", sentence: "" };
    const away = vi.fn();
    render(panel({ draft: { id: "c-2", text: "Which pier?", done: away } }));
    await waitFor(() => expect(away).toHaveBeenCalledWith(expect.stringContaining("not here")));
  });

  it("starts listening when the microphone on the line was pressed", async () => {
    render(panel({ dictate: 1 }));
    await waitFor(() => expect(capture).toHaveBeenCalledOnce());
    expect(screen.getByTestId("dictation-status")).toHaveTextContent("Opening microphone…");
  });

  it("folds on Escape and keeps the map's keys from what is typed", async () => {
    const [onFold, onMapKey] = [vi.fn(), vi.fn()];
    render(
      // biome-ignore lint/a11y/noStaticElementInteractions: stands for the map around it.
      <div onKeyDown={onMapKey}>{panel({ onFold })}</div>,
    );
    const field = await screen.findByTestId("companion-chat-input");
    fireEvent.keyDown(field, { key: "l" });
    fireEvent.keyDown(field, { key: "Escape" });
    expect(onMapKey).not.toHaveBeenCalled();
    expect(onFold).toHaveBeenCalledOnce();
  });

  it("says why nobody is there, and where to change it", async () => {
    answers["companion.status"] = {
      enabled: false,
      connected: false,
      reason: "off",
      sentence: "",
    };
    render(panel());
    expect(await screen.findByRole("note")).toHaveTextContent("No companion connected");
    expect(screen.getByRole("button", { name: "Settings › Companion" })).toBeInTheDocument();
  });
});
