/**
 * Ground failure isolation (D-123, E01-REQ-11):
 * - Retrying an async failing map chunk keeps `riverState === "not-here"` without flickering to
 *   `"there"` while pending or re-rejecting, and clears only once `<View />` resolves and mounts.
 * - A PlaceFeeds chunk that fails to load or throws is isolated by FeedsBoundary and keeps both
 *   the River map and a standing room alive and interactive.
 * - A Room chunk that fails to load takes only itself away and retries next visit.
 * - A concurrent room switch never swallows a map failure in flight.
 * - A River map that fails flips `riverFailureStore` to `"not-here"` so views open directly
 *   without `<Ground>` and the side menu stays visible, until the River recovers.
 */
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { useLayoutEffect, useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { RiverViewProps } from "@/components/graph-journey/river-view";
import { AppShell } from "@/components/layout/app-shell";
import { riverFailureStore, riverGroundStore } from "@/lib/room/river-state";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { type PrimaryView, primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { MAP_COMES_MS } from "@/lib/stores/side-menu";
import { Ground } from "./ground";
import { JOURNEY_FAILED_SENTENCE, JOURNEY_LOADING_SENTENCE } from "./journey-view";

const FACE = { left: 260, top: 160, width: 720, height: 540 };

const roomChunk = vi.hoisted(() => ({ loads: 0, failNext: 0 }));
vi.mock("@/components/room/room", async (original) => {
  roomChunk.loads += 1;
  if (roomChunk.failNext > 0) {
    roomChunk.failNext -= 1;
    throw new Error("chunk failed");
  }
  return await original<object>();
});

const mapChunk = vi.hoisted(() => ({
  failNext: 0,
  throwRender: false,
  pendingGate: null as Promise<void> | null,
}));
vi.mock("@/components/graph-journey/river-view", async () => {
  if (mapChunk.pendingGate !== null) {
    await mapChunk.pendingGate;
  }
  if (mapChunk.failNext > 0) {
    mapChunk.failNext -= 1;
    throw new Error("map chunk failed");
  }
  return {
    default: function MockRiver({ room }: RiverViewProps) {
      if (mapChunk.throwRender) throw new Error("map render failed");
      const [pings, setPings] = useState(0);
      useLayoutEffect(() => room?.door.place(FACE), [room]);
      return (
        <section aria-label="River">
          <button type="button" onClick={() => setPings((n) => n + 1)}>
            Ping map ({pings})
          </button>
        </section>
      );
    },
  };
});

const feedsChunk = vi.hoisted(() => ({ failNext: 0, throwRender: false }));
vi.mock("@/lib/places/feeds", () => {
  if (feedsChunk.failNext > 0) {
    feedsChunk.failNext -= 1;
    throw new Error("feeds chunk failed");
  }
  const MockFeeds = () => {
    if (feedsChunk.throwRender) throw new Error("feeds render failed");
    return null;
  };
  return { default: MockFeeds, PhonePlaceFeeds: MockFeeds };
});

vi.mock("@/components/sync/drives-sync-panel", async (original) => ({
  ...(await original<object>()),
  DrivesSyncPane: function MockSyncPane() {
    const [text, setText] = useState("");
    return (
      <section aria-label="Queue">
        <p>The queue</p>
        <input
          aria-label="Queue filter"
          value={text}
          onChange={(event) => setText(event.target.value)}
        />
      </section>
    );
  },
}));

vi.mock("@/lib/ipc/client", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/ipc/client")>();
  const pending = () => new Promise(() => {});
  return {
    ...actual,
    uiOpenFilesInWindowGet: vi.fn(async () => false),
    subscribeInbox: pending,
    unsubscribeInbox: vi.fn(async () => {}),
    subscribeConnectionStatus: pending,
    unsubscribeConnectionStatus: vi.fn(async () => {}),
    subscribeEncryptionStatus: pending,
    unsubscribeEncryptionStatus: vi.fn(async () => {}),
    subscribeKeyBackupStatus: pending,
    unsubscribeKeyBackupStatus: vi.fn(async () => {}),
    subscribeBridgeHealth: pending,
    unsubscribeBridgeHealth: vi.fn(async () => {}),
    subscribeVerification: pending,
    unsubscribeVerification: vi.fn(async () => {}),
  };
});

const failures = vi.hoisted(() => ({ logged: [] as string[] }));
vi.mock("@/lib/failure", async (original) => ({
  ...(await original<object>()),
  logFailure: (source: string) => () => {
    failures.logged.push(source);
  },
}));

beforeEach(() => {
  capabilitiesStore.setState({
    capabilities: { ...DEFAULT_CAPABILITIES, trayIcon: true },
    hydrated: true,
  });
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  failures.logged.length = 0;
  roomChunk.failNext = 0;
  mapChunk.failNext = 0;
  mapChunk.throwRender = false;
  mapChunk.pendingGate = null;
  feedsChunk.failNext = 0;
  feedsChunk.throwRender = false;
  riverFailureStore.getState().setFailed(false);
  riverGroundStore.setState({ search: null, roomless: false });
  vi.useRealTimers();
  primaryViewStore.setState({ view: "inbox" as PrimaryView });
  capabilitiesStore.setState({ capabilities: DEFAULT_CAPABILITIES, hydrated: false });
});

const pane = <section aria-label="Queue">The queue</section>;
const sync = <Ground view={{ id: "sync", title: "Sync" }} pane={pane} />;

describe("Ground and FeedsBoundary failure isolation (E01-REQ-11)", () => {
  // Runs first, before `@/components/graph-journey/river-view`, `@/lib/places/feeds`, or
  // `@/components/room/room` are cached, so real async chunk import rejections execute.
  it("keeps riverState not-here across an async retry that rejects again, and clears only once the map mounts", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    // Also exercise PlaceFeeds chunk import rejection while river-view loads.
    feedsChunk.failNext = 1;
    mapChunk.failNext = 2;
    primaryViewStore.setState({ view: RIVER_VIEW });
    render(<AppShell />);

    expect(await screen.findByRole("alert")).toHaveTextContent(JOURNEY_FAILED_SENTENCE);
    await waitFor(() => expect(riverFailureStore.getState().failed).toBe(true));
    await waitFor(() => expect(failures.logged).toContain("journey.feeds"));
    expect(document.querySelector("[data-river-state]")).toHaveAttribute(
      "data-river-state",
      "not-here",
    );

    // Record every riverFailureStore transition across the failing retry: it must NEVER flicker to false.
    const transitions: boolean[] = [];
    const unsubscribe = riverFailureStore.subscribe((state) => transitions.push(state.failed));

    let releaseSecondAttempt: () => void = () => {};
    mapChunk.pendingGate = new Promise<void>((resolve) => {
      releaseSecondAttempt = resolve;
    });

    const failureSurface = screen.getByRole("region", { name: "River" });
    fireEvent.click(within(failureSurface).getByRole("button", { name: "Retry" }));
    expect(screen.getByText(JOURNEY_LOADING_SENTENCE)).toBeInTheDocument();
    expect(riverFailureStore.getState().failed).toBe(true);
    expect(document.querySelector("[data-river-state]")).toHaveAttribute(
      "data-river-state",
      "not-here",
    );

    // Let the second attempt reject: state stays not-here throughout without a single false flip.
    mapChunk.pendingGate = null;
    await act(async () => releaseSecondAttempt());
    expect(await screen.findByRole("alert")).toHaveTextContent(JOURNEY_FAILED_SENTENCE);
    expect(riverFailureStore.getState().failed).toBe(true);
    expect(transitions.includes(false)).toBe(false);

    // Third attempt succeeds asynchronously: stays not-here while loading, then flips to there once mounted.
    let releaseThirdAttempt: () => void = () => {};
    mapChunk.pendingGate = new Promise<void>((resolve) => {
      releaseThirdAttempt = resolve;
    });
    fireEvent.click(
      within(screen.getByRole("region", { name: "River" })).getByRole("button", { name: "Retry" }),
    );
    expect(screen.getByText(JOURNEY_LOADING_SENTENCE)).toBeInTheDocument();
    expect(riverFailureStore.getState().failed).toBe(true);

    mapChunk.pendingGate = null;
    await act(async () => releaseThirdAttempt());
    const pingButton = await screen.findByRole("button", { name: "Ping map (0)" });
    await waitFor(() => expect(riverFailureStore.getState().failed).toBe(false));
    expect(document.querySelector("[data-river-state]")).toHaveAttribute(
      "data-river-state",
      "there",
    );

    fireEvent.click(pingButton);
    expect(screen.getByRole("button", { name: "Ping map (1)" })).toBeInTheDocument();
    unsubscribe();
  });

  // Before the room has loaded once: it is asked for no more then.
  it("has the menu at once beside a view whose room did not load, and hides it with that view", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    roomChunk.failNext = 1;
    primaryViewStore.setState({ view: RIVER_VIEW });
    render(<AppShell />);
    await screen.findByRole("button", { name: /^Ping map/ });
    act(() => riverGroundStore.setState({ search: () => {} }));
    const nav = () => screen.queryByRole("navigation", { name: "Views" });
    expect(nav()).toBeNull();
    act(() => primaryViewStore.getState().setView("sync"));
    expect(await screen.findByText("The queue")).toBeInTheDocument();
    await waitFor(() => expect(document.querySelector('[data-slot="ground"]')).toBeNull());
    expect(document.querySelector(".room")).toBeNull();
    expect(nav()).toBeInTheDocument();
    fireEvent.click(within(nav() as HTMLElement).getByRole("button", { name: "River" }));
    expect(await screen.findByRole("button", { name: /^Ping map/ })).toBeInTheDocument();
    expect(nav()).toBeNull();
  });

  it("draws the view without a room when that did not load, and asks for it again the next time", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const loadsBefore = roomChunk.loads;
    roomChunk.failNext = 1;
    const view = render(sync);
    expect(await screen.findByText("The queue")).toBeInTheDocument();
    expect(document.querySelector(".room")).toBeNull();
    expect(riverFailureStore.getState().failed).toBe(false);
    // No bar with `Places` stands over it, which the side menu goes by.
    expect(riverGroundStore.getState().roomless).toBe(true);
    await act(async () => view.rerender(<Ground view={null} pane={null} />));
    expect(riverGroundStore.getState().roomless).toBe(false);
    view.rerender(sync);
    await waitFor(() => expect(document.querySelector(".room")).not.toBeNull());
    expect(roomChunk.loads).toBe(loadsBefore + 2);
  });

  it("isolates a failing PlaceFeeds render and keeps both the River map and a standing room interactive", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    feedsChunk.throwRender = true;
    primaryViewStore.setState({ view: "sync" });
    render(<AppShell />);

    await waitFor(() => expect(failures.logged).toContain("journey.feeds"));
    expect(riverFailureStore.getState().failed).toBe(false);
    expect(document.querySelector("[data-river-state]")).toHaveAttribute(
      "data-river-state",
      "there",
    );
    expect(document.querySelector(".room")).not.toBeNull();

    fireEvent.click(await screen.findByRole("button", { name: "Ping map (0)" }));
    expect(screen.getByRole("button", { name: "Ping map (1)" })).toBeInTheDocument();

    const input = screen.getByLabelText("Queue filter");
    fireEvent.change(input, { target: { value: "still alive" } });
    expect(input).toHaveValue("still alive");
  });

  it("does not lose map failure when a concurrent room switch occurs before its microtask runs", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    const view = render(sync);
    await waitFor(() => expect(document.querySelector(".room")).not.toBeNull());

    // Fail the map and switch rooms synchronously in the same act before microtasks drain.
    mapChunk.throwRender = true;
    act(() => {
      view.rerender(
        <Ground
          view={{ id: "files", title: "Files" }}
          pane={<section aria-label="Files">The files</section>}
        />,
      );
    });

    await waitFor(() => expect(riverFailureStore.getState().failed).toBe(true));
    expect(document.querySelector(".room")).toBeNull();
    expect(screen.getByRole("region", { name: "Files" })).toBeInTheDocument();
  });

  it("flips riverFailureStore to not-here when the map fails so views open directly without Ground", async () => {
    vi.spyOn(console, "error").mockImplementation(() => {});
    mapChunk.throwRender = true;
    primaryViewStore.setState({ view: RIVER_VIEW });
    render(<AppShell />);

    expect(await screen.findByRole("alert")).toHaveTextContent(JOURNEY_FAILED_SENTENCE);
    await waitFor(() => expect(riverFailureStore.getState().failed).toBe(true));
    expect(document.querySelector("[data-river-state]")).toHaveAttribute(
      "data-river-state",
      "not-here",
    );

    const nav = screen.getByRole("navigation", { name: "Views" });
    const failureSurface = screen.getByRole("region", { name: "River" });
    expect(within(failureSurface).getByRole("button", { name: "Retry" })).toBeInTheDocument();
    expect(within(failureSurface).getByRole("button", { name: "Settings" })).toBeInTheDocument();
    expect(within(failureSurface).getByRole("button", { name: "Logs" })).toBeInTheDocument();
    expect(within(failureSurface).getByRole("button", { name: "Update" })).toBeInTheDocument();
    expect(within(failureSurface).getByRole("button", { name: "Quit" })).toBeInTheDocument();

    // Opening Sync, Chats, or Settings opens each directly without `<Ground>`.
    fireEvent.click(within(nav).getByRole("button", { name: "Sync" }));
    expect(await screen.findByRole("region", { name: "Queue" })).toBeInTheDocument();
    expect(document.querySelector('[data-slot="ground"]')).toBeNull();
    expect(document.querySelector(".room")).toBeNull();
    expect(document.querySelector("[data-river-state]")).toHaveAttribute(
      "data-river-state",
      "not-here",
    );

    fireEvent.click(within(nav).getByRole("button", { name: "Chats" }));
    expect(screen.getByRole("main")).toBeInTheDocument();
    expect(document.querySelector('[data-slot="ground"]')).toBeNull();

    fireEvent.click(within(nav).getByRole("button", { name: "Settings" }));
    expect(document.querySelector('[data-slot="ground"]')).toBeNull();

    // Returning to River once the map is healthy resets failure once `<View />` commits and restores `<Ground>`.
    mapChunk.throwRender = false;
    fireEvent.click(within(nav).getByRole("button", { name: "River" }));
    expect(await screen.findByRole("button", { name: "Ping map (0)" })).toBeInTheDocument();
    await waitFor(() => expect(riverFailureStore.getState().failed).toBe(false));
    expect(document.querySelector("[data-river-state]")).toHaveAttribute(
      "data-river-state",
      "there",
    );

    // The menu stood for want of the River, and goes with that.
    act(() => riverGroundStore.setState({ search: () => {} }));
    expect(screen.queryByRole("navigation", { name: "Views" })).toBeNull();
    act(() => primaryViewStore.getState().setView("sync"));
    await waitFor(() => expect(document.querySelector(".room")).not.toBeNull());
  });

  it("shows the menu to whoever waits the whole time for a map whose bar does not come", async () => {
    vi.useFakeTimers();
    primaryViewStore.setState({ view: RIVER_VIEW });
    // This map never says that its bar stands.
    render(<AppShell />);
    const nav = () => screen.queryByRole("navigation", { name: "Views" });
    act(() => void vi.advanceTimersByTime(MAP_COMES_MS - 1));
    expect(nav()).toBeNull();
    act(() => void vi.advanceTimersByTime(1));
    expect(nav()).toBeInTheDocument();
    vi.useRealTimers();
    act(() => riverGroundStore.setState({ search: () => {} }));
    expect(nav()).toBeNull();
  });
});
