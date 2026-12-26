/**
 * The conversation as a place on the map (D-122): when there is one, what it is called, and its neighbours,
 * which come from recorded facts alone.
 */
import { act, cleanup, render, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { PlaceVm } from "@/components/graph-journey/places/contract";
import { NO_VIEW } from "@/lib/ipc/companion-inside";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import type { ProjectLinks, SessionHere } from "@/lib/people/sessions";
import * as sessions from "@/lib/people/sessions";
import { companionStore, resetCompanionForTest } from "@/lib/stores/companion";
import { companionInsideStore, resetCompanionInsideForTest } from "@/lib/stores/companion-inside";
import {
  companionPage,
  companionProject,
  companionStatus,
  companionThread,
} from "../../../dev/companion-fixture";
import type { SavedNodeResolution } from "./companion-saved";
import * as savedNodes from "./companion-saved";
import { ConversationPlace, conversationVm, neighboursOf } from "./conversation";
import { publishedStore, showPlaces } from "./published";

const GUIDE = companionProject("guide", "Field guide", "field-guide");
const row = (id: string, parts: Partial<ThreadRowVm> = {}) =>
  companionThread(id, { title: "Restore map position", project: GUIDE, ...parts });
const SESSION: SessionHere = {
  server: "local",
  domain: "harbor",
  node: "n-session",
  title: "Field guide",
  active: true,
  projects: [GUIDE.key],
  rooms: [],
  people: [],
  drive: "harbor",
  folder: "2026-12-01-field-guide",
  stone: "keeper://d/harbor/node/n-session",
} as unknown as SessionHere;
const LINKS: ProjectLinks = {
  sessions: [SESSION],
  rooms: [
    {
      session: SESSION,
      written: "#pier:example.org",
      at: {
        address: "#pier:example.org",
        uri: "matrix:r/pier:example.org",
        rooms: [
          { accountId: "a-1", roomId: "!r", name: "Pier\u202Eplan", network: null },
          { accountId: "a-2", roomId: "!r", name: "Pier plan", network: null },
        ],
      } as never,
    },
    { session: SESSION, written: "#gone:example.org", at: null },
  ],
  people: [
    {
      session: SESSION,
      written: "20-people/ana.md",
      state: "here",
      name: "Ana",
      link: "keeper://d/harbor/node/n-ana",
    },
    { session: SESSION, written: "20-people/ben.md", state: "here", name: "Ben", link: null },
    { session: SESSION, written: "../out.md", state: "outside" },
  ],
  more: 0,
};
const SAVED: SavedNodeResolution = {
  kind: "node",
  link: "keeper://d/harbor/node/n-saved",
  domain: "harbor",
  nodeId: "n-saved",
  title: "Restore map position",
};

const place = (): PlaceVm | undefined =>
  publishedStore.getState().places.find(({ id }) => id === "conversation");
const lives = (threadId: string | null, environmentId: string | null = "env-fixture") =>
  companionInsideStore.setState({
    main: true,
    vm: { state: "ready", place: "inside", threadId, environmentId },
  });

beforeEach(() => {
  resetCompanionForTest(true);
  resetCompanionInsideForTest({ main: true });
  companionStore.setState({
    status: companionStatus(null),
    active: companionPage([
      row("t-a", { saved: "keeper://d/harbor/path/a.md" }),
      row("t-b", { title: " " }),
    ]),
  });
  showPlaces([]);
  vi.spyOn(sessions, "projectLinks").mockResolvedValue({ of: { [GUIDE.key]: LINKS }, unread: [] });
  vi.spyOn(savedNodes, "readSavedConversationNodes").mockResolvedValue({
    byThread: new Map(),
    presentDomains: new Set(["harbor"]),
    unread: [],
  });
  vi.spyOn(savedNodes, "resolveSavedNode").mockReturnValue(SAVED);
});
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("its neighbours", () => {
  it("are the file, the sessions and their people, in this order, and no room, which leads out of the river", () => {
    const links = neighboursOf(row("t-a"), SAVED, LINKS);
    expect(links.map(({ verb, title }) => `${verb}: ${title}`)).toEqual([
      "Saved in: Restore map position",
      "Works in: Field guide",
      "Person: Ana",
    ]);
    // Each leads to its own place on the map.
    expect(links.map(({ target }) => target.to)).toEqual(["node", "node", "node"]);
    const hides = { ...SESSION, title: "Pier\u202Eplan", folder: "2026\u200B-pier" };
    const [link] = neighboursOf(row("t-b"), null, { ...LINKS, sessions: [hides] });
    expect([link.title, link.detail]).toEqual(["Pier\uFFFDplan", "2026\uFFFD-pier"]);
  });

  it("are none where nothing is known: no file that is gone, no person the map has no stone of", () => {
    expect(neighboursOf(row("t-a"), { kind: "unkept" }, undefined)).toEqual([]);
    const gone = { kind: "gone", domain: "harbor", sentence: "Gone." } as const;
    expect(neighboursOf(row("t-a"), gone, { ...LINKS, sessions: [], rooms: [] })).toHaveLength(1);
  });
});

describe("the place", () => {
  const INSIDE = { vm: NO_VIEW, opening: null, refusal: null, access: true };
  const READY = { ...NO_VIEW, state: "ready", threadId: "t-a" } as const;

  it("is there while the view is inside, is asked for, or was refused; and never without access", () => {
    expect(conversationVm(INSIDE, null, [])).toBeNull();
    expect(conversationVm({ ...INSIDE, vm: READY }, null, [])).not.toBeNull();
    expect(conversationVm({ ...INSIDE, opening: { threadId: "t-a" } }, null, [])).not.toBeNull();
    expect(conversationVm({ ...INSIDE, refusal: "It is asleep." }, null, [])).not.toBeNull();
    expect(conversationVm({ ...INSIDE, vm: { ...READY, place: "window" } }, null, [])).toBeNull();
    expect(conversationVm({ ...INSIDE, vm: READY, access: false }, null, [])).toBeNull();
  });

  it("is not held by a refusal once the conversation is in its own window, but by one on its way", () => {
    const apart = { ...INSIDE, vm: { ...READY, place: "window" as const }, refusal: "Asleep." };
    expect(conversationVm(apart, null, [])).toBeNull();
    expect(conversationVm({ ...apart, opening: { threadId: "t-b" } }, null, [])).not.toBeNull();
  });

  it("is called what the row says as plain text, and no more than is known without one", () => {
    const named = (title: string) =>
      conversationVm({ ...INSIDE, vm: READY }, row("t-a", { title }), [])?.title;
    expect(named("Plan\u202E<b>\u0007")).toBe("Plan\uFFFD<b>\uFFFD");
    expect(named(" ")).toBe("Untitled conversation");
    expect(conversationVm({ ...INSIDE, vm: READY }, null, [])?.title).toBe("Conversation");
    const fresh = { ...INSIDE, opening: { prompt: "" } };
    expect(conversationVm(fresh, null, [])?.title).toBe("New conversation");
  });
});

describe("the feed", () => {
  it("says nothing without a conversation, and reads nothing until the person stands there", async () => {
    render(<ConversationPlace />);
    expect(place()).toBeUndefined();
    act(() => lives("t-a"));
    expect(place()).toMatchObject({ title: "Restore map position", face: { links: [] }, ties: [] });
    expect(place()?.face.draw).toBeTypeOf("function");
    expect(sessions.projectLinks).not.toHaveBeenCalled();
    expect(savedNodes.readSavedConversationNodes).not.toHaveBeenCalled();
    act(() => showPlaces(["conversation"]));
    await waitFor(() => expect(place()?.face.links).toHaveLength(3));
    expect(sessions.projectLinks).toHaveBeenCalledWith([GUIDE.key]);
  });

  it("follows T3 Code to another conversation: its title, and only its own neighbours", async () => {
    render(<ConversationPlace />);
    act(() => {
      showPlaces(["conversation"]);
      lives("t-a");
    });
    await waitFor(() => expect(place()?.face.links).toHaveLength(3));
    act(() => lives("t-b"));
    expect(place()?.title).toBe("Untitled conversation");
    // It is saved nowhere; the project is the same one.
    expect(place()?.face.links.map(({ verb }) => verb)).toEqual(["Works in", "Person"]);
  });

  it("has no row for another machine's conversation, though the id be one of here", () => {
    render(<ConversationPlace />);
    act(() => lives("t-a", "env-far"));
    expect(place()).toMatchObject({ title: "Conversation", face: { links: [] } });
  });

  it.each(["not_connected", "revoked", "off"] as const)("goes from the map when %s", (reason) => {
    render(<ConversationPlace />);
    act(() => lives("t-a"));
    expect(place()).toBeDefined();
    act(() => companionStore.setState({ status: companionStatus(reason) }));
    expect(place()).toBeUndefined();
  });

  it("stays when T3 Code only stopped, and goes with the map", () => {
    const { unmount } = render(<ConversationPlace />);
    act(() => lives("t-a"));
    act(() => companionStore.setState({ status: companionStatus("not_running") }));
    expect(place()).toBeDefined();
    unmount();
    expect(place()).toBeUndefined();
  });

  it.each(["before", "after"])("says how large the river is, drawn %s it", async (when) => {
    const river = document.createElement("div");
    river.className = "journey-plane";
    Object.defineProperties(river, {
      clientWidth: { value: 1368 },
      clientHeight: { value: 910 },
    });
    if (when === "before") document.body.append(river);
    render(<ConversationPlace />);
    if (when === "after") document.body.append(river);
    await waitFor(() =>
      expect(companionInsideStore.getState().river).toMatchObject({ width: 1368, height: 910 }),
    );
    river.remove();
  });

  it("looks for the river only until it is there, then at what holds it", async () => {
    const river = (width: number) => {
      const plane = document.createElement("div");
      plane.className = "journey-plane";
      Object.defineProperties(plane, {
        clientWidth: { value: width },
        clientHeight: { value: 910 },
      });
      return plane;
    };
    const held = document.createElement("main");
    held.append(river(1368));
    document.body.append(held);
    const watch = vi.spyOn(MutationObserver.prototype, "observe");
    const { unmount } = render(<ConversationPlace />);
    const width = () => companionInsideStore.getState().river?.width;
    expect(width()).toBe(1368);
    expect(watch.mock.calls.filter(([, how]) => how?.subtree && how.childList)).toEqual([]);
    expect(watch).toHaveBeenLastCalledWith(held, { childList: true, subtree: false });
    // Made anew in the same place, also after it was gone for a moment.
    held.replaceChildren(river(1200));
    await waitFor(() => expect(width()).toBe(1200));
    held.replaceChildren();
    await act(async () => {});
    held.replaceChildren(river(1000));
    await waitFor(() => expect(width()).toBe(1000));
    unmount();
    held.remove();
    watch.mockRestore();
  });
});
