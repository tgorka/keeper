/**
 * Messages on the map (E06-REQ-15, E06-REQ-12): what it says of chats and agent conversations over
 * the pure function, and the feed over the shell's one inbox subscription.
 */
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { PlaceVm } from "@/components/graph-journey/places/contract";
import { AppShell } from "@/components/layout/app-shell";
import { useInboxSubscription } from "@/hooks/use-inbox-subscription";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import type {
  AgentSessionRowVm,
  AgentSessionsBatch,
  InboxBatch,
  InboxRoomVm,
} from "@/lib/ipc/client";
import { accountStatusStore } from "@/lib/stores/account-status";
import { accountsStore } from "@/lib/stores/accounts";
import { agentSessionsStore } from "@/lib/stores/agent-sessions";
import { capabilitiesStore, DEFAULT_CAPABILITIES } from "@/lib/stores/capabilities";
import { homeStore } from "@/lib/stores/hidden-views";
import { type PrimaryView, primaryViewStore } from "@/lib/stores/primary-view";
import { roomsStore } from "@/lib/stores/rooms";
import { spacesStore } from "@/lib/stores/spaces";
import { homeVm } from "@/test/home-vm";
import { placesFixture } from "../../../dev/river-places-fixture";
import { MessagesPlace, type MessagesState, messagesVm } from "./messages";
import { publishedStore, publishPlace } from "./published";

const messagesOpen = vi.hoisted(() => vi.fn(async (..._room: string[]) => true));
vi.mock("@/lib/ipc/messenger/window", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/messenger/window")>()),
  messagesOpen,
}));

const NOW = Date.UTC(2026, 11, 22, 14, 0);
const ACCOUNT = "01ARZ3NDEKTSV4RRFFQ69G5FAV";

const room = (id: string, parts: Partial<InboxRoomVm> = {}): InboxRoomVm => ({
  accountId: ACCOUNT,
  hueIndex: 0,
  roomId: `!${id}:example.org`,
  displayName: id,
  lastMessage: `${id} wrote`,
  timestamp: NOW - 60_000,
  avatarUrl: null,
  isUnread: false,
  mentionCount: 0,
  isArchived: false,
  isPinned: false,
  isFavourite: false,
  network: null,
  networkId: null,
  muteState: "none",
  ...parts,
});

const session = (id: string, parts: Partial<AgentSessionRowVm> = {}): AgentSessionRowVm => ({
  database: "neuradrive",
  sessionId: id,
  title: id,
  titleWrite: { state: "confirmed" },
  displayName: `nixi · ${id}`,
  handle: `nixi-${id}`,
  createdAtMs: NOW - 86_400_000,
  trust: "Trusted",
  instances: [],
  agentActor: "nixi",
  agentName: "Nixi",
  agentMark: "N",
  archived: false,
  lastActivityMs: NOW - 120_000,
  choosesDrives: false,
  choosesModel: false,
  ...parts,
});

const deeds = () => ({
  chat: vi.fn(),
  session: vi.fn(),
  chats: vi.fn(() => null),
  agents: vi.fn(() => null),
});

type Chats = NonNullable<MessagesState["chats"]>;
const chats = (rooms: InboxRoomVm[], parts: Partial<Chats> = {}): Chats => ({
  rooms,
  marked: new Map(),
  read: "read",
  within: null,
  ...parts,
});
const agents = (rows: AgentSessionRowVm[], read: "read" | "reading" | "failed" = "read") => ({
  rows,
  read,
});
function here(parts: Partial<MessagesState>): PlaceVm {
  const place = messagesVm({ chats: null, agents: null, alerts: null, go: deeds(), ...parts });
  if (place === null) throw new Error("Messages is not on the map");
  return place;
}

describe("what Messages says", () => {
  it("is offline where it would be quiet, and never in the place of what is to be read or answered", () => {
    const offline = { offline: true };
    const says = (
      rooms: InboxRoomVm[],
      more: Partial<Chats> = {},
      rows: AgentSessionRowVm[] = [],
    ) => here({ chats: chats(rooms, { ...offline, ...more }), agents: agents(rows) }).reading;
    expect(says([room("ana")])).toEqual({ tone: "quiet", text: "Offline", icon: "clock" });
    expect(says([], { read: "reading" }).text).toBe("Offline");
    expect(says([room("ana", { isUnread: true })]).text).toBe("1 unread");
    expect(says([room("ana")], {}, [session("s", { attention: "needsYou" })]).text).toBe(
      "Nixi needs you",
    );
    expect(says([room("ana")], {}, [session("s", { attention: "working" })]).text).toBe(
      "Nixi is working",
    );
    expect(says([room("ana")], { read: "failed" }).text).toBe("Not checked");
  });

  it("is not there with no chat account and no agent conversation", () => {
    const none = { chats: null, alerts: null, go: deeds() };
    expect(messagesVm({ ...none, agents: agents([]) })).toBeNull();
    expect(messagesVm({ ...none, agents: agents([], "failed") })).toBeNull();
    expect(messagesVm({ ...none, agents: agents([], "reading") })?.reading).toMatchObject({
      text: "Loading",
      unknown: "yet",
    });
    expect(
      messagesVm({ ...none, agents: agents([session("old", { archived: true })]) }),
    ).toBeNull();
  });

  it("counts a muted room as the badge does, and a room once", () => {
    const muted = room("pilots", {
      isUnread: true,
      muteState: "muted",
    });
    const place = here({
      chats: chats([
        room("ada", { isUnread: true }),
        // Pinned a moment ago: still in the inbox it is leaving.
        room("ferry", { isUnread: true, isPinned: true }),
        room("ferry", { isUnread: true }),
        muted,
        room("quiet"),
        room("silenced", { muteState: "muted" }),
      ]),
    });
    expect(place.reading).toEqual({
      tone: "fresh",
      text: "3 unread",
      icon: "mail",
      onlyFresh: true,
    });
    expect(place.face.lead).toBe("3 are unread.");
    expect(place.face.rows).toHaveLength(5);
    expect(place.face.rows.filter(({ fresh }) => fresh)).toHaveLength(3);
  });

  it("follows what the person just marked, ahead of the stream", () => {
    const ada = room("ada", { isUnread: true });
    const place = here({
      chats: chats([ada], { marked: new Map([[`${ACCOUNT}|${ada.roomId}`, false]]) }),
    });
    expect(place.reading).toEqual({ tone: "quiet", text: "All read", icon: "mail" });
    expect(place.face.lead).toBe("Everything is read.");
  });

  it("says who waits for an answer first, whatever is newer or unread", () => {
    const place = here({
      chats: chats([room("ada", { isUnread: true, timestamp: NOW })]),
      agents: agents([
        session("brief", { attention: "needsYou", lastActivityMs: NOW - 9_000_000 }),
        session("plan", { attention: "working", agentName: "Maki", agentActor: "maki" }),
        session("import", { attention: "doneUnread", lastActivityMs: NOW - 5_000 }),
      ]),
    });
    expect(place.reading).toEqual({
      tone: "warn",
      text: "Nixi needs you",
      icon: "agent",
      onlyFresh: true,
    });
    expect(place.face.lead).toBe("Nixi needs your answer, 2 are unread and Maki is working.");
    expect(
      place.face.rows.map(({ title, detail, tone, fresh }) => [title, detail, tone, fresh]),
    ).toEqual([
      ["Nixi", "Needs your answer: brief", "warn", true],
      ["ada", "ada wrote", undefined, true],
      ["Nixi", "Finished: import", "fresh", true],
      ["Maki", "Working: plan", "live", false],
    ]);
    expect(place.face.rows[0].drive).toEqual({ domain: "neuradrive" });
  });

  it("counts agents, not their conversations", () => {
    const two = [session("a", { attention: "needsYou" }), session("b", { attention: "needsYou" })];
    expect(here({ agents: agents(two) }).reading.text).toBe("Nixi needs you");
    const others = [two[0], session("c", { attention: "needsYou", agentName: "Maki" })];
    expect(here({ agents: agents(others) }).reading.text).toBe("2 agents need you");
    const working = others.map((row) => ({ ...row, attention: "working" as const }));
    expect(here({ agents: agents(working) }).reading).toMatchObject({
      tone: "live",
      text: "2 agents working",
    });
  });

  it("never says all is read of what it did not read", () => {
    const failed = here({ chats: chats([], { read: "failed" }), agents: agents([]) });
    expect(failed.reading).toEqual({ tone: "warn", text: "Not checked", icon: "warning" });
    expect(failed.face.note).toBe("Your chats could not be read. Open Chats to try again.");
    const early = here({ chats: chats([], { read: "reading" }) });
    expect(early.reading.text).toBe("Not read yet");
    expect(early.face.lead).toBeNull();
    // What is known to wait is said whatever else failed.
    const some = here({
      chats: chats([], { read: "failed" }),
      agents: agents([session("brief", { attention: "needsYou" })]),
    });
    expect(some.reading.text).toBe("Nixi needs you");
    const unknown = here({ agents: agents([session("brief", { attention: "unknown" })]) });
    expect(unknown.reading.text).toBe("1 not checked");
    // A filter hides rooms from the count: the words say how far they reach.
    const filtered = here({ chats: chats([room("ada")], { within: "Work" }) });
    expect(filtered.reading.text).toBe("All read in Work");
    expect(filtered.face.note).toBe("Chats shows only Work now: the rest is not counted here.");
    // The dock counts every room: the flag itself says that it does not.
    const narrowed = chats([room("ada", { isUnread: true })], { within: "Work" });
    expect(here({ chats: narrowed }).reading).toMatchObject({
      tone: "fresh",
      text: "1 unread in Work",
    });
    expect(here({ chats: narrowed }).face.lead).toBe("1 is unread in Work.");
    const both = here({
      chats: narrowed,
      agents: agents([session("import", { attention: "doneUnread" })]),
    });
    expect(both.reading.text).toBe("2 unread, chats in Work only");
  });

  it("opens a row where it is read, and leads to what it raises", () => {
    const go = deeds();
    const ada = room("ada");
    const brief = session("brief");
    const place = here({ chats: chats([ada]), agents: agents([brief]), alerts: "2 new", go });
    for (const { target } of place.face.rows) if (target?.to === "elsewhere") target.run();
    expect(go.chat).toHaveBeenCalledWith(ada);
    expect(go.session).toHaveBeenCalledWith(brief);
    expect(place.face.acts.map(({ label }) => label)).toEqual(["Open Chats", "Open Agents"]);
    expect(place.face.links).toEqual([
      expect.objectContaining({ detail: "2 new", target: { to: "place", id: "notifications" } }),
    ]);
    expect(here({ agents: agents([brief]) }).face.links).toEqual([]);
    // Companion E01 S6: the two lead to each other while the companion is on the map.
    expect(here({ agents: agents([brief]), companion: "3 working" }).face.links).toEqual([
      expect.objectContaining({ detail: "3 working", target: { to: "place", id: "companion" } }),
    ]);
  });
});

// ── The feed ─────────────────────────────────────────────────────────────────────────────────

const ipc = vi.hoisted(() => ({
  subscribeInbox: vi.fn(),
  unsubscribeInbox: vi.fn(),
  agentsSessionsSubscribe: vi.fn(),
  agentsSessionsUnsubscribe: vi.fn(),
}));
vi.mock("@/lib/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/lib/ipc/client")>()),
  ...ipc,
}));

/** What Rust streams, as the test sends it. */
const streams = {
  inbox: (_: InboxBatch): void => {},
  agents: (_: AgentSessionsBatch): void => {},
};
const inbox = (rooms: InboxRoomVm[]) =>
  act(() => streams.inbox({ ops: [{ op: "reset", rooms }], total: rooms.length }));
const conversations = (rows: AgentSessionRowVm[]) =>
  act(() => streams.agents({ ops: [{ op: "reset", rows }], total: rows.length }));
const place = () => publishedStore.getState().places.find(({ id }) => id === "messages");
const signIn = () =>
  accountsStore.getState().addAccount({
    accountId: ACCOUNT,
    userId: "@ada:example.org",
    homeserverUrl: "https://example.org/",
    hueIndex: 0,
    provider: "password",
  });

/** The shell's one subscription beside the feed, as in keeper's window. */
function Window() {
  useInboxSubscription();
  return <MessagesPlace />;
}

describe("the Messages feed", () => {
  beforeEach(() => {
    for (const one of Object.values(ipc)) one.mockReset();
    ipc.subscribeInbox.mockImplementation(async (onInbox: typeof streams.inbox) => {
      streams.inbox = onInbox;
      return 1;
    });
    ipc.agentsSessionsSubscribe.mockImplementation(async (onBatch: typeof streams.agents) => {
      streams.agents = onBatch;
      return "agents-1";
    });
    ipc.unsubscribeInbox.mockResolvedValue(undefined);
    ipc.agentsSessionsUnsubscribe.mockResolvedValue(undefined);
    accountsStore.getState().clear();
    roomsStore.getState().clear();
    roomsStore.getState().selectRoom(null);
    spacesStore.getState().clear();
    agentSessionsStore.setState({ rows: [], loaded: false, error: null, selected: null });
    primaryViewStore.getState().setView("journey" as PrimaryView);
  });
  afterEach(() => {
    cleanup();
    resetCoreClientForTest();
    publishedStore.setState({ places: [] });
    primaryViewStore.getState().setView("inbox");
  });

  it("says a new unread while River is on screen (JP/AD-8)", async () => {
    // The real River: the chat list is not on screen, and nothing but the shell hears the inbox.
    resetCoreClientForTest({
      call: async () => ({ domains: [] }),
      watch: () => ({ started: Promise.resolve(), stop() {} }),
      describe: () => Promise.reject(new Error("unused")),
    } as unknown as CoreClient);
    capabilitiesStore.setState({
      capabilities: { ...DEFAULT_CAPABILITIES, trayIcon: true },
      hydrated: true,
    });
    signIn();
    render(
      <>
        <AppShell />
        <MessagesPlace />
      </>,
    );
    expect(await screen.findByText("No drive is on this device.")).toBeInTheDocument();
    expect(screen.queryByRole("list", { name: "Conversations" })).not.toBeInTheDocument();
    inbox([room("ada"), room("ferry")]);
    conversations([]);
    expect(place()?.reading.text).toBe("All read");
    inbox([room("ada", { isUnread: true, timestamp: NOW }), room("ferry")]);
    expect(place()?.reading).toMatchObject({ tone: "fresh", text: "1 unread" });
    expect(place()?.face.rows[0]).toMatchObject({ title: "ada", fresh: true });
    expect(ipc.subscribeInbox).toHaveBeenCalledTimes(1);

    // Going to Chats and back keeps the one subscription: Rust would drop the first for a second.
    act(() => primaryViewStore.getState().setView("inbox"));
    expect(await screen.findByRole("list", { name: "Conversations" })).toBeInTheDocument();
    act(() => primaryViewStore.getState().setView("journey" as PrimaryView));
    expect(ipc.subscribeInbox).toHaveBeenCalledTimes(1);
    expect(ipc.unsubscribeInbox).not.toHaveBeenCalled();
  });

  it("opens a chat in the messages window and a conversation as the agents' list does", async () => {
    signIn();
    render(<Window />);
    await waitFor(() => expect(ipc.agentsSessionsSubscribe).toHaveBeenCalled());
    inbox([room("ada", { timestamp: NOW })]);
    conversations([session("brief")]);
    const [ada, brief] = place()?.face.rows ?? [];
    const before = primaryViewStore.getState().view;
    act(() => ada.target?.to === "elsewhere" && ada.target.run());
    expect(messagesOpen).toHaveBeenCalledExactlyOnceWith(ACCOUNT, "!ada:example.org");
    // The map stays, and no chat is chosen behind it.
    expect(primaryViewStore.getState().view).toBe(before);
    expect(roomsStore.getState().selected).toBeNull();
    act(() => brief.target?.to === "elsewhere" && brief.target.run());
    expect(primaryViewStore.getState().view).toBe("agents");
    expect(agentSessionsStore.getState().selected).toEqual({
      database: "neuradrive",
      sessionId: "brief",
    });
  });

  it("holds the agents' conversations alone where there is no account, and nothing where hidden", async () => {
    const { unmount } = render(<Window />);
    await waitFor(() => expect(ipc.agentsSessionsSubscribe).toHaveBeenCalled());
    // Whether there is a conversation nobody knows yet.
    expect(place()?.reading.text).toBe("Loading");
    conversations([session("brief", { attention: "working" })]);
    expect(place()?.reading.text).toBe("Nixi is working");
    expect(place()?.face.acts.map(({ id }) => id)).toEqual(["agents"]);
    expect(ipc.subscribeInbox).not.toHaveBeenCalled();

    act(() => homeStore.getState().applyHome(homeVm({ hiddenViews: ["agents"] })));
    expect(place()).toBeUndefined();
    await waitFor(() => expect(ipc.agentsSessionsUnsubscribe).toHaveBeenCalledWith("agents-1"));
    act(() => homeStore.getState().applyHome(homeVm()));
    expect(place()).toBeDefined();
    unmount();
    expect(place()).toBeUndefined();
  });

  it("is offline while no account's chats can be reached, and as before once they are", async () => {
    signIn();
    render(<Window />);
    await waitFor(() => expect(ipc.agentsSessionsSubscribe).toHaveBeenCalled());
    inbox([room("ada")]);
    conversations([]);
    act(() => accountStatusStore.getState().setStatus(ACCOUNT, "offline"));
    expect(place()?.reading).toMatchObject({ tone: "quiet", text: "Offline" });
    act(() => accountStatusStore.getState().setStatus(ACCOUNT, "online"));
    expect(place()?.reading.text).toBe("All read");
    act(() => accountStatusStore.getState().reset());
  });

  it("names the Space that narrows Chats, and what Notifications says", async () => {
    signIn();
    render(<Window />);
    await waitFor(() => expect(ipc.agentsSessionsSubscribe).toHaveBeenCalled());
    inbox([room("ada")]);
    conversations([]);
    act(() => {
      spacesStore.setState({
        spaces: [{ accountId: ACCOUNT, spaceId: "!work:example.org", name: "Work" }] as never,
        activeSpace: { accountId: ACCOUNT, spaceId: "!work:example.org" },
      });
      const alerts = placesFixture(NOW).find(({ id }) => id === "notifications");
      publishPlace("notifications", alerts ?? null);
      if (alerts) publishPlace("companion", { ...alerts, id: "companion", title: "Companion" });
    });
    expect(place()?.reading.text).toBe("All read in Work");
    expect(place()?.face.links.map(({ title, detail }) => [title, detail])).toEqual([
      ["Notifications", "2 new"],
      ["Companion", "2 new"],
    ]);
    act(() => publishPlace("companion", null));
    expect(place()?.face.links).toHaveLength(1);
  });
});
