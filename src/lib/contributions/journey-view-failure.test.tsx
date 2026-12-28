/**
 * The River view's boundary against the shell's own binding (no injected loader): the journey's
 * chunk is mocked to fail its first load, or its map to throw. A failed `lazy` must never latch —
 * Retry, and leaving the view and coming back, load the chunk again. In the main window, failure
 * also offers Settings, Logs (Updates & about › Debug mode), Update, and (on desktop only) Quit
 * beside Retry (E01-REQ-11).
 */
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { platformStore } from "@/lib/stores/platform";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import { DesktopJourneyView } from "./journey-shell";
import { JOURNEY_FAILED_SENTENCE, JourneyView } from "./journey-view";

const chunk = vi.hoisted(() => ({ loads: 0, failNext: 0, throwRender: false }));
vi.mock("@/components/graph-journey/river-view", () => {
  chunk.loads += 1;
  if (chunk.failNext > 0) {
    chunk.failNext -= 1;
    throw new Error("chunk failed");
  }
  return {
    default: function MockRiver() {
      if (chunk.throwRender) throw new Error("render failed");
      return <p>the map</p>;
    },
  };
});

vi.mock("@/lib/places/feeds", () => ({
  default: () => null,
  PhonePlaceFeeds: () => null,
}));

const mockExit = vi.hoisted(() => vi.fn(async (_code?: number) => {}));
vi.mock("@tauri-apps/plugin-process", () => ({
  exit: mockExit,
}));

vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  uiOpenFilesInWindowGet: vi.fn(async () => false),
}));

const failures = vi.hoisted(() => ({ logged: [] as string[] }));
vi.mock("@/lib/failure", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/failure")>()),
  logFailure: (source: string) => () => {
    failures.logged.push(source);
  },
}));

afterEach(() => {
  cleanup();
  failures.logged.length = 0;
  chunk.failNext = 0;
  chunk.throwRender = false;
  mockExit.mockReset().mockResolvedValue(undefined);
  platformStore.setState({ disclosure: null, tablet: false });
  primaryViewStore.setState({ view: "inbox" });
  settingsUiStore.getState().clearReveal();
  vi.restoreAllMocks();
});

describe("the River view's boundary (INV-14, E02-REQ-22, E01-REQ-11)", () => {
  it("says the map could not open when its chunk fails, and loads it again after leaving and coming back", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    chunk.failNext = 1;
    render(<JourneyView />);
    expect(await screen.findByRole("alert")).toHaveTextContent(JOURNEY_FAILED_SENTENCE);
    expect(failures.logged).toContain("journey.view");
    // Plain JourneyView (web build) renders Retry alone and stays decoupled from desktop shell stores.
    expect(screen.getByRole("button", { name: "Retry" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Settings" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Logs" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Update" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Quit" })).toBeNull();
    // Leave the view and come back: a fresh load, not the latched rejection.
    cleanup();
    render(<JourneyView />);
    expect(await screen.findByText("the map")).toBeInTheDocument();
    expect(screen.queryByRole("alert")).toBeNull();
    expect(chunk.loads).toBe(2);
  });

  it("contains a map that throws, and Retry draws it again", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    chunk.throwRender = true;
    render(<JourneyView />);
    expect(await screen.findByText(JOURNEY_FAILED_SENTENCE)).toBeInTheDocument();
    expect(failures.logged).toEqual(["journey.view"]);
    chunk.throwRender = false;
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByText("the map")).toBeInTheDocument();
  });

  it("offers Settings, Logs, Update and Quit beside Retry in DesktopJourneyView on desktop", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    chunk.throwRender = true;
    render(<DesktopJourneyView />);
    expect(await screen.findByRole("alert")).toHaveTextContent(JOURNEY_FAILED_SENTENCE);

    expect(screen.getByRole("button", { name: "Retry" })).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Settings" }));
    expect(primaryViewStore.getState().view).toBe("settings");
    expect(settingsUiStore.getState().reveal).toBeNull();

    primaryViewStore.setState({ view: "journey" as never });
    fireEvent.click(screen.getByRole("button", { name: "Logs" }));
    expect(primaryViewStore.getState().view).toBe("settings");
    expect(settingsUiStore.getState().reveal).toEqual({
      section: "about",
      focusId: "debug-mode",
    });

    primaryViewStore.setState({ view: "journey" as never });
    settingsUiStore.getState().clearReveal();
    fireEvent.click(screen.getByRole("button", { name: "Update" }));
    expect(primaryViewStore.getState().view).toBe("settings");
    expect(settingsUiStore.getState().reveal).toEqual({
      section: "about",
      focusId: null,
    });

    fireEvent.click(screen.getByRole("button", { name: "Quit" }));
    await waitFor(() => expect(mockExit).toHaveBeenCalledWith(0));

    // A rejected exit logs under journey.quit rather than leaking an unhandled rejection.
    mockExit.mockRejectedValueOnce(new Error("exit blocked"));
    fireEvent.click(screen.getByRole("button", { name: "Quit" }));
    await waitFor(() => expect(failures.logged).toContain("journey.quit"));

    // Retry still recovers cleanly.
    chunk.throwRender = false;
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(await screen.findByText("the map")).toBeInTheDocument();
  });

  it("has the list of all places in what stands instead of the map, and its rows lead to the views", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    chunk.throwRender = true;
    primaryViewStore.setState({ view: "journey" as never });
    render(<DesktopJourneyView />);
    const button = await screen.findByRole("button", { name: "Places" });
    button.focus();
    fireEvent.click(button);
    const list = await screen.findByRole("list", { name: "Places" });
    expect(button).toHaveAttribute("aria-expanded", "true");
    const names = within(list)
      .getAllByRole("button")
      .map((row) => row.getAttribute("aria-label"));
    expect(names).toEqual(expect.arrayContaining(["Chats", "Files", "Sync", "Settings"]));
    // There is no way to a map that failed: `Retry` stands beside.
    expect(names).not.toContain("River");
    // Escape is the list's once the focus is in it, which comes a moment after the list.
    await waitFor(() => expect(list).toContainElement(document.activeElement as HTMLElement));
    fireEvent.keyDown(document.activeElement as Element, { key: "Escape" });
    expect(screen.queryByRole("list", { name: "Places" })).toBeNull();
    expect(button).toHaveFocus();
    // Nor is there a river to go back to.
    fireEvent.click(button);
    fireEvent.click(await screen.findByRole("button", { name: "Close" }));
    expect(screen.queryByRole("list", { name: "Places" })).toBeNull();
    expect(button).toHaveFocus();
    fireEvent.click(button);
    fireEvent.click(await screen.findByRole("button", { name: "Sync" }));
    expect(primaryViewStore.getState().view).toBe("sync");
    expect(screen.queryByRole("list", { name: "Places" })).toBeNull();
  });

  it("omits Quit on mobile while keeping Settings, Logs (about/debug-mode), and Update", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    platformStore.setState({
      disclosure: {
        heading: "On this phone",
        lines: [],
        docsUrl: "https://example.org/mobile",
        docsLabel: "Mobile",
      },
      tablet: false,
    });
    chunk.throwRender = true;
    render(<DesktopJourneyView />);
    expect(await screen.findByRole("alert")).toHaveTextContent(JOURNEY_FAILED_SENTENCE);

    expect(screen.getByRole("button", { name: "Retry" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Settings" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Update" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Quit" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Places" })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Logs" }));
    expect(primaryViewStore.getState().view).toBe("settings");
    expect(settingsUiStore.getState().reveal).toEqual({
      section: "about",
      focusId: "debug-mode",
    });
  });

  it("omits desktop recovery buttons in a detached journey window", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    chunk.throwRender = true;
    render(<DesktopJourneyView detached />);
    expect(await screen.findByRole("alert")).toHaveTextContent(JOURNEY_FAILED_SENTENCE);
    expect(screen.getByRole("button", { name: "Retry" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Settings" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Logs" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Update" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Quit" })).toBeNull();
  });
});
