/**
 * Drafts on the map (all-in-river E03-REQ-04), with the real feed, stone and cards: a list without a
 * word of a draft, one draft whole on the stone, and Approvals' own guards on what a press does there.
 */
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { StrictMode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useStore } from "zustand";

const said = vi.hoisted(() => vi.fn());
vi.mock("sonner", () => ({ toast: Object.assign(said, { error: said }) }));
vi.mock("@/lib/open-room", () => ({ openRoom: vi.fn() }));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  invoke: vi.fn(),
  approveDraft: vi.fn(),
  listPendingDrafts: vi.fn(),
  loadDraft: vi.fn(),
  saveDraft: vi.fn(),
  keepDraft: vi.fn(async () => undefined),
  clearDraft: vi.fn(),
  loadRemoteDraft: vi.fn(async () => null),
  mirrorDraft: vi.fn(async () => undefined),
  clearDraftMirror: vi.fn(async () => undefined),
  frontendErrorReport: vi.fn(async () => undefined),
}));

import { ApprovalPane } from "@/components/approval/approval-pane";
import { MAYBE_SENT, ROOM_CHANGED } from "@/components/approval/drafted-section";
import {
  CHANGED_ELSEWHERE,
  GONE_ELSEWHERE,
  ROOM_NOT_KNOWN,
} from "@/components/approval/drafts-stone-body";
import { NOT_SENT_CHANGED, ownDraftsStore, restOwnForTest } from "@/components/approval/own-drafts";
import { Composer } from "@/components/chat/composer";
import { PlaceStone } from "@/components/graph-journey/places/place-stone";
import { editCounts } from "@/lib/close-edits";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import { resetDraftWritesForTest, writeAllNow } from "@/lib/draft-writes";
import {
  type ApprovalDraftVm,
  approveDraft,
  clearDraft,
  invoke,
  listPendingDrafts,
  loadDraft,
  saveDraft,
} from "@/lib/ipc/client";
import type { AddressedRoomVm } from "@/lib/ipc/gen/AddressedRoomVm";
import type { MessagesDraftVm } from "@/lib/ipc/gen/MessagesDraftVm";
import { hasKeptDrafts, purgeDrafts } from "@/lib/kept-drafts";
import { keptTextsStore, resetKeptTextsForTest, setOffers, untold } from "@/lib/kept-texts";
import { accountsStore } from "@/lib/stores/accounts";
import {
  ConversationStoresProvider,
  createConversationStores,
} from "@/lib/stores/conversation-stores";
import { draftsStore } from "@/lib/stores/drafts";
import { draftsStoneStore, ownRow, programRow } from "@/lib/stores/drafts-stone";
import { homeStore } from "@/lib/stores/hidden-views";
import { primaryViewStore, RIVER_VIEW } from "@/lib/stores/primary-view";
import { resetDraftedForTest, restForTest } from "@/lib/stores/proposed-drafts";
import { roomsStore } from "@/lib/stores/rooms";
import { homeVm } from "@/test/home-vm";
import { draftFixture, draftsFake } from "../../../dev/messenger/drafts";
import { DraftsPlace, type DraftsState, draftsVm } from "./drafts";
import { publishedStore } from "./published";
import { requestedPlaceStore, resetRequestedPlaceForTest } from "./requested-place";

const TEAM = "matrix:roomid/team:h";
/** So long after this window came to the front, what others wrote is read (`SETTLED_MS`), and to spare. */
const READ_MS = 1_600;
const NOW = Date.now();
const MINUTE = 60_000;
const team = (over: Partial<AddressedRoomVm> = {}): AddressedRoomVm => ({
  accountId: "a",
  roomId: "!team:h",
  name: "Team",
  network: "Slack",
  members: 12,
  ...over,
});
const own = (name: string, over: Partial<ApprovalDraftVm> = {}): ApprovalDraftVm => ({
  accountId: "a",
  accountUserId: "@me:h",
  hueIndex: 0,
  roomId: `!${name.toLowerCase()}:h`,
  displayName: name,
  network: null,
  body: `half a word to ${name}`,
  updatedTs: NOW - MINUTE,
  ...over,
});

/** What a room is called here: `!ana:h` is Ana. */
const nameOf = (roomId: string) => `${roomId[1].toUpperCase()}${roomId.slice(2, -2)}`;

/** The person's drafts as Rust has them. */
let kept: ApprovalDraftVm[];
let rooms: Record<string, AddressedRoomVm[]>;
let programs: ReturnType<typeof draftsFake>;

const at = (accountId: string, roomId: string) => (one: ApprovalDraftVm) =>
  one.accountId === accountId && one.roomId === roomId;

const place = () => publishedStore.getState().places.find(({ id }) => id === "drafts");

function Stone() {
  const shown = useStore(publishedStore, ({ places }) => places.find(({ id }) => id === "drafts"));
  if (shown === undefined) return <p>The map</p>;
  return (
    <ul>
      <PlaceStone
        place={shown}
        bounds={{ left: 400, top: 160, width: 615, height: 540 }}
        cutout="outcrop-water"
        onlyFresh={false}
        onOnlyFresh={() => {}}
        pin={<button type="button">Pin</button>}
        returnedTo={null}
        onRow={() => {}}
        onTarget={(target) => {
          if (target.to === "elsewhere") target.run();
        }}
        driveOf={() => undefined}
      />
    </ul>
  );
}

/** The feed of the map, a stone the person may stand on, and what else is on the page. */
function River({ stands = true, approvals = false }: { stands?: boolean; approvals?: boolean }) {
  return (
    <>
      <DraftsPlace />
      {stands && <Stone />}
      {approvals && <ApprovalPane />}
      <input aria-label="Search" />
    </>
  );
}

/** Longer than this window rests between two lists: the list says first what became of a step. */
const LIST_FIRST = { settlesAfterMs: 400 };

async function show(
  drafts: MessagesDraftVm[],
  mine: ApprovalDraftVm[],
  order: Parameters<typeof draftsFake>[1] = {},
) {
  kept = mine;
  programs = draftsFake(drafts, order);
  resetCoreClientForTest({
    call: (operation: string, input: unknown) => programs.operations[operation](input),
  } as unknown as CoreClient);
  const drawn = render(<River />);
  await waitFor(() => expect(place()?.face.rows).toHaveLength(drafts.length + mine.length));
  await waitFor(() =>
    expect(place()?.face.rows.map(({ title }) => title)).not.toContain("Looking for its room…"),
  );
  restForTest();
  return drawn;
}

const rowOf = (id: string) =>
  document.querySelector<HTMLElement>(`[data-place-row="${id}"]`) as HTMLElement;
/** A press on a row, and its card once that came. */
async function open(id: string) {
  fireEvent.click(rowOf(id));
  const card = await screen.findByRole("article");
  await act(async () => {});
  return within(card);
}
const button = (name: string) => screen.getByRole("button", { name });
const press = (name: string) => fireEvent.click(button(name));
/** A press once what stands there came to rest. */
const calmly = (name: string) => {
  restForTest();
  restOwnForTest();
  press(name);
};
const write = (value: string) =>
  fireEvent.change(screen.getByRole("textbox", { name: /draft/i }), { target: { value } });
const text = () =>
  document.querySelector("[data-slot='drafted-text'], [data-slot='own-draft-text']")?.textContent;
const settle = () => act(async () => {});
const sent = () => vi.mocked(approveDraft).mock.calls;

beforeEach(() => {
  resetDraftedForTest();
  resetRequestedPlaceForTest();
  resetKeptTextsForTest();
  resetDraftWritesForTest();
  // A send that another test left on its way.
  ownDraftsStore.setState({ sending: [] });
  draftsStoneStore.getState().leave();
  said.mockReset();
  primaryViewStore.setState({ view: RIVER_VIEW });
  homeStore.setState({ home: null, settled: true });
  rooms = { [TEAM]: [team()] };
  accountsStore.setState({ accounts: [{ accountId: "a", userId: "@me:h" }] as never });
  vi.mocked(approveDraft).mockReset().mockResolvedValue(undefined);
  vi.mocked(listPendingDrafts)
    .mockReset()
    .mockImplementation(async () => [...kept]);
  vi.mocked(loadDraft)
    .mockReset()
    .mockImplementation(
      async (accountId, roomId) => kept.find(at(accountId, roomId))?.body ?? null,
    );
  vi.mocked(saveDraft)
    .mockReset()
    .mockImplementation(async (accountId, roomId, body) => {
      const known = kept.find(at(accountId, roomId));
      if (known === undefined) kept = [...kept, own(nameOf(roomId), { accountId, roomId, body })];
      else kept = kept.map((one) => (one === known ? { ...one, body } : one));
    });
  vi.mocked(clearDraft)
    .mockReset()
    // As Rust: with `own` only what reads as one of them goes, and it says whether one stays.
    .mockImplementation(async (accountId, roomId, own) => {
      const known = kept.find(at(accountId, roomId));
      if (known !== undefined && own?.includes(known.body) === false) return true;
      kept = kept.filter((one) => one !== known);
      return false;
    });
  vi.mocked(invoke)
    .mockReset()
    .mockImplementation(async (_command, args) =>
      (args as { addresses: string[] }).addresses.map((address) => ({
        address,
        uri: address,
        rooms: rooms[address] ?? [],
      })),
    );
});
afterEach(async () => {
  cleanup();
  // What a card hands over as it goes is of its own test alone.
  await new Promise((resolve) => setTimeout(resolve));
  purgeDrafts();
  resetDraftedForTest();
  resetCoreClientForTest();
  draftsStore.getState().clear();
  accountsStore.getState().clear();
  homeStore.setState({ home: null, settled: true });
  primaryViewStore.setState({ view: "inbox" });
});

describe("what Drafts says", () => {
  const go = { open: vi.fn(), back: vi.fn(), leave: vi.fn(), again: () => null };
  const vm = (over: Partial<DraftsState> = {}) =>
    draftsVm({
      programs: [],
      programsFailed: null,
      rooms: { [TEAM]: [team()] },
      own: { rows: [], read: true, queryFailed: false },
      accounts: [{ accountId: "a", userId: "@me:h" }],
      open: null,
      openTitle: null,
      returnTo: null,
      go,
      ...over,
    });
  const secret = (id: string, atMs: number) =>
    draftFixture(id, { room: TEAM, text: "SENTINEL", from: "SENTINEL", session: "SENTINEL", atMs });
  const mine = (rows: ApprovalDraftVm[]) => ({ rows, read: true, queryFailed: false });

  it("lists programs' drafts first and the newest of each, with none of their words", () => {
    const said = vm({
      programs: [secret("old", NOW - 9 * MINUTE), secret("new", NOW)],
      own: mine([
        own("Ana", { body: "SENTINEL", updatedTs: NOW - 5 * MINUTE }),
        own("Ben", { body: "SENTINEL", updatedTs: NOW - MINUTE }),
      ]),
    });
    expect(said.reading).toMatchObject({ tone: "warn", text: "2 to send" });
    expect(said.reading.act).toBeUndefined();
    expect(said.face.rows.map(({ id, title, detail }) => [id, title, detail])).toEqual([
      ["draft:new", "Team", "From a program"],
      ["draft:old", "Team", "From a program"],
      ["own:a !ben:h", "Ben", "You"],
      ["own:a !ana:h", "Ana", "You"],
    ]);
    expect(said.face.rows.flatMap(({ acts }) => acts ?? [])).toEqual([]);
    expect(said.face.acts).toEqual([]);
    expect(JSON.stringify(said)).not.toContain("SENTINEL");
    const open = vm({ programs: [secret("new", NOW)], open: "draft:new" });
    expect(open.face).toMatchObject({ crumb: "Team", bodyKey: "draft:new", rows: [] });
    expect(JSON.stringify(open)).not.toContain("SENTINEL");
  });

  it("is quiet of the person's own, and names the account where there are several", () => {
    const accounts = [
      { accountId: "a", userId: "@me:h" },
      { accountId: "b", userId: "@me:work" },
    ];
    const rows = [own("Ana"), own("Ben"), own("Cy", { accountId: "b", accountUserId: "@me:work" })];
    const said = vm({ own: mine(rows), accounts, programs: [] });
    expect(said.reading).toMatchObject({ tone: "quiet", text: "3 not sent" });
    expect(said.face.rows[2].detail).toBe("You, @me:work");
    const details = (rooms: DraftsState["rooms"]) =>
      vm({ programs: [secret("d", NOW)], accounts, rooms }).face.rows[0];
    expect(details({ [TEAM]: [team()] }).detail).toBe("From a program, @me:h");
    // Which of two sends it is still the person's to say.
    expect(details({ [TEAM]: [team(), team({ accountId: "b" })] }).detail).toBe("From a program");
    expect(details({ [TEAM]: [] }).title).toBe("For a room you are not in");
    expect(details({}).title).toBe("Looking for its room…");
  });

  it("never says that nothing waits when it does not know", () => {
    expect(vm()).toMatchObject({
      reading: { text: "Nothing waits" },
      face: { empty: "Nothing waits to be sent." },
    });
    expect(vm({ programs: null }).face.empty).toBe("Reading what waits to be sent.");
    const failed = vm({ programsFailed: "keeper is locked." });
    expect(failed.reading).toMatchObject({ tone: "warn", text: "Not checked", unknown: "now" });
    expect(failed.face.empty).toBe("What waits to be sent is not known now.");
    expect(failed.face.note).toContain("keeper is locked.");
    const old = vm({ own: { rows: [own("Ana")], read: true, queryFailed: true } });
    expect(old.face.rows).toHaveLength(1);
    expect(old.face.note).toContain("may be out of date");
    expect(old.face.acts.map(({ label }) => label)).toEqual(["Try again"]);
  });
});

describe("one draft, whole on the stone", () => {
  it("is changed and sent once, another is thrown away, and Approvals was never opened", async () => {
    await show(
      [draftFixture("d1", { room: TEAM, text: "The bild is green" })],
      [own("Ana"), own("Ben", { updatedTs: NOW - 5 * MINUTE })],
    );
    expect(place()?.reading.text).toBe("1 to send");
    expect(document.body).not.toHaveTextContent("half a word");
    expect(document.body).not.toHaveTextContent("bild");

    await open(programRow("d1"));
    expect(screen.getByText("Drafts › Team")).toBeInTheDocument();
    expect(text()).toBe("The bild is green");
    press("Edit");
    write("The build is green");
    calmly("Send");
    press("Sending…");
    await waitFor(() => expect(place()?.face.crumb).toBeUndefined());
    expect(sent()).toEqual([["a", "!team:h", "The build is green", TEAM]]);
    // The list is back, and the focus on the row that has its place.
    await waitFor(() => expect(rowOf(ownRow("a", "!ana:h"))).toHaveFocus());

    await open(ownRow("a", "!ana:h"));
    expect(text()).toBe("half a word to Ana");
    press("Edit");
    write("a whole word to Ana");
    calmly("Send");
    await waitFor(() => expect(rowOf(ownRow("a", "!ben:h"))).toHaveFocus());
    expect(sent()[1]).toEqual(["a", "!ana:h", "a whole word to Ana"]);
    expect(kept.map(({ displayName }) => displayName)).toEqual(["Ben"]);

    await open(ownRow("a", "!ben:h"));
    calmly("Discard");
    await waitFor(() => expect(screen.getByRole("heading", { name: "Drafts" })).toHaveFocus());
    expect(kept).toEqual([]);
    expect(sent()).toHaveLength(2);
    // Undo stands for 5 seconds, as in Approvals.
    const [words, { duration, action }] = said.mock.lastCall ?? [];
    expect([words, duration, action.label]).toEqual(["Draft discarded", 5000, "Undo"]);
    action.onClick();
    await waitFor(() => expect(rowOf(ownRow("a", "!ben:h"))).not.toBeNull());
    expect(kept).toMatchObject([{ roomId: "!ben:h", body: "half a word to Ben" }]);
    expect(primaryViewStore.getState().view).toBe(RIVER_VIEW);
  });

  it.each([
    ["a program's", programRow("d1")],
    ["the person's own", ownRow("a", "!ana:h")],
  ])("sends and discards nothing of %s by a double click on its row", async (_, id) => {
    await show([draftFixture("d1", { room: TEAM })], [own("Ana")]);
    await open(id);
    // The second half of it.
    press("Send");
    press("Discard");
    await settle();
    expect(sent()).toEqual([]);
    expect(programs.steps).toEqual([]);
    expect(kept).toHaveLength(1);
    calmly("Send");
    await waitFor(() => expect(sent()).toHaveLength(1));
  });

  it.each([
    ["a program's", programRow("d1")],
    ["the person's own", ownRow("a", "!ana:h")],
  ])("takes no key for %s that is held since before its card came", async (_, id) => {
    await show([draftFixture("d1", { room: TEAM })], [own("Ana")]);
    vi.useFakeTimers({ toFake: ["Date"] });
    try {
      // Enter on a row opens it, and stays down.
      fireEvent.keyDown(rowOf(id), { key: "Enter" });
      await screen.findByRole("article");
      await settle();
      // Long after: the key is still down.
      vi.setSystemTime(Date.now() + 5_000);
      press("Send");
      await settle();
      expect(sent()).toEqual([]);
      fireEvent.keyUp(document.body, { key: "Enter" });
      vi.setSystemTime(Date.now() + 5_000);
      await act(() => new Promise((resolve) => setTimeout(resolve, 600)));
      press("Send");
      await waitFor(() => expect(sent()).toHaveLength(1));
    } finally {
      vi.useRealTimers();
    }
  });

  it("wants a fresh look when the room of a program's draft changed, and keeps the focus where it is", async () => {
    await show([draftFixture("d1", { room: TEAM })], []);
    await open(programRow("d1"));
    press("Edit");
    const field = screen.getByRole("textbox", { name: "Text of the draft" });
    field.focus();
    rooms[TEAM] = [team({ name: "Everybody", members: 400 })];
    await act(async () => accountsStore.setState(({ accounts }) => ({ accounts: [...accounts] })));
    expect(screen.getByText("Drafts › Everybody")).toBeInTheDocument();
    expect(field).toHaveFocus();
    expect(screen.getByRole("article")).toHaveTextContent(ROOM_CHANGED);
    expect(button("Send")).toBeDisabled();
    restForTest();
    button("I have looked").focus();
    press("I have looked");
    // The button went with what it did, and the card has the focus: Escape still leads to the list.
    await waitFor(() => expect(screen.getByRole("article")).toHaveFocus());
    calmly("Send");
    await waitFor(() => expect(sent()).toHaveLength(1));
  });

  it("says of a program's draft that it may have gone, as Approvals does", async () => {
    await show([draftFixture("d1", { room: TEAM, state: "maybe_sent" })], []);
    await open(programRow("d1"));
    expect(screen.getByText(MAYBE_SENT)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Send" })).toBeNull();
  });

  it("keeps a draft that did not go, with the words that were changed", async () => {
    vi.mocked(approveDraft).mockRejectedValue(new Error("offline"));
    await show([], [own("Ana")]);
    await open(ownRow("a", "!ana:h"));
    press("Edit");
    write("mine");
    calmly("Send");
    await waitFor(() => expect(said).toHaveBeenCalledTimes(1));
    expect(said.mock.calls[0][0]).toMatch(/still here/);
    expect(screen.getByRole("textbox", { name: "Edit draft for Ana" })).toHaveValue("mine");
    expect(kept).toHaveLength(1);
  });

  it("has the changed words in the draft before they go, and there they stay when it fails", async () => {
    let fail = (_: Error) => {};
    let atSend: string | undefined;
    vi.mocked(approveDraft).mockImplementation(() => {
      atSend = kept[0].body;
      return new Promise((_, reject) => {
        fail = reject;
      });
    });
    const { rerender } = await show([], [own("Ana")]);
    await open(ownRow("a", "!ana:h"));
    press("Edit");
    write("mine");
    calmly("Send");
    await waitFor(() => expect(sent()).toHaveLength(1));
    expect(atSend).toBe("mine");
    // The person leaves while it is on its way.
    rerender(<River stands={false} />);
    await act(async () => fail(new Error("offline")));
    await settle();
    expect(kept[0].body).toBe("mine");
    expect(saveDraft).toHaveBeenCalledTimes(1);
  });

  it("sends nothing a second time that the messages window sent, before this one knows of it", async () => {
    await show([], [own("Ana"), own("Ben")]);
    await open(ownRow("a", "!ana:h"));
    kept = kept.filter(({ displayName }) => displayName !== "Ana");
    calmly("Send");
    await waitFor(() => expect(said).toHaveBeenCalledWith(NOT_SENT_CHANGED));
    await waitFor(() => expect(place()?.face.rows).toHaveLength(1));
    expect(sent()).toEqual([]);
  });

  it("sends no text that is another one in the chat by now, and shows that one", async () => {
    await show([], [own("Ana")]);
    await open(ownRow("a", "!ana:h"));
    kept = [own("Ana", { body: "written on there" })];
    calmly("Send");
    await waitFor(() => expect(screen.getByText(CHANGED_ELSEWHERE)).toBeInTheDocument());
    expect(text()).toBe("written on there");
    expect(sent()).toEqual([]);
    expect(kept[0].body).toBe("written on there");
  });

  it("takes the focus from nobody who is elsewhere when the draft is gone", async () => {
    let done = () => {};
    vi.mocked(approveDraft).mockReturnValue(new Promise((resolve) => (done = resolve)));
    await show([], [own("Ana"), own("Ben")]);
    await open(ownRow("a", "!ana:h"));
    calmly("Send");
    screen.getByRole("textbox", { name: "Search" }).focus();
    await act(async () => done());
    await waitFor(() => expect(place()?.face.crumb).toBeUndefined());
    expect(screen.getByRole("textbox", { name: "Search" })).toHaveFocus();
  });
});

describe("words that are not finished", () => {
  const leaving: [string, (drawn: { rerender(ui: React.ReactNode): void }) => void][] = [
    ["a flag", ({ rerender }) => rerender(<River stands={false} />)],
    [
      "Escape",
      () => {
        const field = screen.getByRole("textbox", { name: /draft/i });
        field.focus();
        // The first leaves the field, the second the draft.
        fireEvent.keyDown(field, { key: "Escape" });
        expect(place()?.face.crumb).toBeDefined();
        fireEvent.keyDown(document.activeElement as Element, { key: "Escape" });
      },
    ],
    ["All drafts", () => press("All drafts")],
    ["a view of keeper's", () => act(() => primaryViewStore.setState({ view: "files" }))],
    ["the end of the map", ({ rerender }) => rerender(<p>keeper</p>)],
  ];

  it.each(leaving)("are there again after %s, for both kinds", async (_, leave) => {
    const drawn = await show(
      [draftFixture("d1", { room: TEAM, text: "a program's" })],
      [own("Ana")],
    );
    for (const [id, words] of [
      [programRow("d1"), "mine for the team"],
      [ownRow("a", "!ana:h"), "mine for Ana"],
    ]) {
      await open(id);
      press("Edit");
      write(words);
      leave(drawn);
      await settle();
      expect(screen.queryByRole("article")).toBeNull();
      act(() => primaryViewStore.setState({ view: RIVER_VIEW }));
      act(() => draftsStoneStore.getState().back());
      drawn.rerender(<River />);
      await waitFor(() => expect(rowOf(id)).not.toBeNull());
      await open(id);
      expect(text()).toBe(words);
      press("All drafts");
      await settle();
    }
    expect(sent()).toEqual([]);
    // The person's own went into the draft itself, so that Approvals and the chat have them too.
    expect(kept[0].body).toBe("mine for Ana");
    expect(hasKeptDrafts()).toBe(false);
  });

  it.each([
    ["were sent", "Send"],
    ["were taken back", "Undo my changes"],
  ])("are written into no draft when they %s in the moment the person leaves", async (_, how) => {
    let done = () => {};
    vi.mocked(approveDraft).mockReturnValue(new Promise((resolve) => (done = resolve)));
    const { rerender } = await show([], [own("Ana")]);
    await open(ownRow("a", "!ana:h"));
    press("Edit");
    write("mine");
    restForTest();
    if (how === "Send") press(how);
    // One drawing for both: the card goes without being drawn once more.
    await act(async () => {
      if (how === "Send") done();
      else press(how);
      await new Promise((resolve) => setTimeout(resolve, 20));
      rerender(<River stands={false} />);
    });
    await settle();
    expect(sent()).toHaveLength(how === "Send" ? 1 : 0);
    // Before it went, and not again.
    expect(saveDraft).toHaveBeenCalledTimes(how === "Send" ? 1 : 0);
    expect(kept.map(({ body }) => body)).toEqual(how === "Send" ? [] : ["half a word to Ana"]);
    expect(hasKeptDrafts()).toBe(false);
  });

  it("outlive a quit: they are written when keeper asks, and told to Rust until they are", async () => {
    await show([], [own("Ana")]);
    await open(ownRow("a", "!ana:h"));
    press("Edit");
    write("mine");
    await act(async () => {
      expect(await writeAllNow("quit")).toBe(true);
    });
    expect(kept[0].body).toBe("mine");
    expect(untold().flatMap(({ texts }) => texts)).toEqual([]);
    // The quit was called off, and the person goes on.
    write("mine, longer");
    calmly("Send");
    await waitFor(() => expect(sent()).toEqual([["a", "!ana:h", "mine, longer"]]));
  });

  it("are kept beside the draft where that cannot be written", async () => {
    vi.mocked(saveDraft).mockRejectedValue(new Error("database is locked"));
    const { rerender } = await show([], [own("Ana")]);
    await open(ownRow("a", "!ana:h"));
    press("Edit");
    write("mine");
    rerender(<River stands={false} />);
    await waitFor(() => expect(hasKeptDrafts()).toBe(true));
    rerender(<River />);
    await waitFor(() => expect(rowOf(ownRow("a", "!ana:h"))).not.toBeNull());
    await open(ownRow("a", "!ana:h"));
    expect(screen.getByRole("textbox", { name: "Edit draft for Ana" })).toHaveValue("mine");
  });

  it("stand beside what another window wrote meanwhile, and neither is lost or sent unread", async () => {
    const { rerender } = await show([], [own("Ana")]);
    await open(ownRow("a", "!ana:h"));
    press("Edit");
    write("mine");
    kept = [own("Ana", { body: "from the messages window" })];
    fireEvent.focus(window);
    await waitFor(() => expect(screen.getByText(CHANGED_ELSEWHERE)).toBeInTheDocument(), {
      timeout: READ_MS,
    });
    expect(screen.getByRole("textbox", { name: "Edit draft for Ana" })).toHaveValue("mine");
    expect(text()).toBe("from the messages window");
    expect(button("Send")).toBeDisabled();
    expect(button("Discard")).toBeDisabled();
    // Left without a look, both stay.
    rerender(<River stands={false} />);
    await settle();
    expect(kept[0].body).toBe("from the messages window");
    rerender(<River />);
    await waitFor(() => expect(rowOf(ownRow("a", "!ana:h"))).not.toBeNull());
    await open(ownRow("a", "!ana:h"));
    expect(screen.getByRole("textbox", { name: "Edit draft for Ana" })).toHaveValue("mine");
    expect(button("Send")).toBeDisabled();
    calmly("I have looked");
    calmly("Send");
    await waitFor(() => expect(sent()).toEqual([["a", "!ana:h", "mine"]]));
    expect(hasKeptDrafts()).toBe(false);
    await waitFor(() => expect(kept).toEqual([]));
    expect(hasKeptDrafts()).toBe(false);
  });

  it("are not unfinished once they are on their way: a quit writes them back into no draft", async () => {
    let done = () => {};
    vi.mocked(approveDraft).mockReturnValue(new Promise((resolve) => (done = resolve)));
    await show([], [own("Ana")]);
    await open(ownRow("a", "!ana:h"));
    press("Edit");
    write("mine");
    restForTest();
    await act(async () => {
      press("Send");
      // In the very task of the press, before anything is drawn anew.
      expect(await writeAllNow("quit")).toBe(true);
    });
    await act(async () => done());
    await waitFor(() => expect(kept).toEqual([]));
    expect(sent()).toHaveLength(1);
    expect(saveDraft).toHaveBeenCalledTimes(1);
    expect(hasKeptDrafts()).toBe(false);
  });

  it("hold their card when the draft is sent elsewhere, and can be kept as a draft", async () => {
    await show([], [own("Ana"), own("Ben")]);
    await open(ownRow("a", "!ana:h"));
    press("Edit");
    write("mine");
    kept = kept.filter(({ displayName }) => displayName !== "Ana");
    fireEvent.focus(window);
    await waitFor(() => expect(screen.getByText(GONE_ELSEWHERE)).toBeInTheDocument(), {
      timeout: READ_MS,
    });
    expect(button("Send")).toBeDisabled();
    calmly("Keep it as a draft");
    await waitFor(() => expect(kept).toHaveLength(2));
    expect(kept.find(at("a", "!ana:h"))?.body).toBe("mine");
    // The card stays, on a draft that waits again.
    await waitFor(() => expect(screen.queryByText(GONE_ELSEWHERE)).toBeNull());
    await waitFor(() => expect(button("Send")).toBeEnabled());
    expect(text()).toBe("mine");
    expect(sent()).toEqual([]);
  });

  it("go with the account that signs out, as its drafts do", async () => {
    const { rerender } = await show([], [own("Ana")]);
    await open(ownRow("a", "!ana:h"));
    press("Edit");
    write("mine");
    // The markers were never filled here, so nothing but the accounts tells of it.
    kept = [];
    await act(async () => accountsStore.setState({ accounts: [] }));
    await waitFor(() => expect(screen.queryByRole("article")).toBeNull());
    expect(ownDraftsStore.getState().rows).toEqual([]);
    rerender(<River stands={false} />);
    await settle();
    expect(saveDraft).not.toHaveBeenCalled();
    expect(hasKeptDrafts()).toBe(false);
  });

  it("are lost to no double mount", async () => {
    kept = [own("Ana")];
    programs = draftsFake([]);
    resetCoreClientForTest({
      call: (operation: string, input: unknown) => programs.operations[operation](input),
    } as unknown as CoreClient);
    render(
      <StrictMode>
        <River />
      </StrictMode>,
    );
    await waitFor(() => expect(rowOf(ownRow("a", "!ana:h"))).not.toBeNull());
    await open(ownRow("a", "!ana:h"));
    press("Edit");
    write("mine");
    await settle();
    expect(saveDraft).not.toHaveBeenCalled();
    expect(screen.getByRole("textbox", { name: "Edit draft for Ana" })).toHaveValue("mine");
  });
});

describe("the text that is read", () => {
  it("is the newest there is as the card comes, and wants a look when it changes after", async () => {
    await show([], [own("Ana")]);
    // The messages window wrote on since the list was read.
    kept = [own("Ana", { body: "written on" })];
    await open(ownRow("a", "!ana:h"));
    await waitFor(() => expect(text()).toBe("written on"));
    expect(screen.queryByText(CHANGED_ELSEWHERE)).toBeNull();
    kept = [own("Ana", { body: "and on" })];
    fireEvent.focus(window);
    await waitFor(() => expect(text()).toBe("and on"), { timeout: READ_MS });
    restForTest();
    expect(button("Send")).toBeDisabled();
    press("I have looked");
    calmly("Send");
    await waitFor(() => expect(sent()).toEqual([["a", "!ana:h", "and on"]]));
  });

  it("is never cut", async () => {
    const long = `${"line\n".repeat(3000)}the end`;
    await show([], [own("Ana", { body: long })]);
    await open(ownRow("a", "!ana:h"));
    expect(text()).toBe(long);
  });
});

describe("Approvals over the stone", () => {
  it("has the draft to itself, with the words that were not finished", async () => {
    const { rerender } = await show([draftFixture("d1", { room: TEAM })], [own("Ana")]);
    await open(ownRow("a", "!ana:h"));
    press("Edit");
    write("a long word to Ana");
    press("Open in Approvals");
    expect(primaryViewStore.getState().view).toBe("approval");
    rerender(<River approvals />);
    await waitFor(() => expect(screen.getByText("a long word to Ana")).toBeInTheDocument());
    // One card, and it is the pane's.
    expect(screen.getAllByRole("article")).toHaveLength(1);
  });

  it("is opened at a program's draft, and not the stone under it", async () => {
    const { rerender } = await show([draftFixture("d1", { room: TEAM })], []);
    await open(programRow("d1"));
    act(() => {
      press("Open in Approvals");
      rerender(<River approvals />);
    });
    await waitFor(() => expect(screen.getByRole("article")).toHaveFocus());
    expect(screen.getByRole("article").closest("section[aria-label='Approvals']")).not.toBeNull();
  });

  it("sends nothing again that is on its way from the stone", async () => {
    let done = () => {};
    vi.mocked(approveDraft).mockReturnValue(new Promise((resolve) => (done = resolve)));
    const { rerender } = await show([], [own("Ana")]);
    await open(ownRow("a", "!ana:h"));
    calmly("Send");
    expect(ownDraftsStore.getState().sending).toEqual(["a !ana:h"]);
    act(() => primaryViewStore.setState({ view: "approval" }));
    rerender(<River approvals />);
    const row = await screen.findByRole("button", { name: /Draft in Ana/ });
    restForTest();
    fireEvent.keyDown(row, { key: "Enter", metaKey: true });
    await settle();
    expect(sent()).toHaveLength(1);
    await act(async () => done());
    await waitFor(() => expect(kept).toEqual([]));
  });
});

describe("where Drafts stands", () => {
  it("is nowhere while nothing waits, and is taken from nobody who stands there", async () => {
    const { rerender } = await show([draftFixture("d1", { room: TEAM })], []);
    await open(programRow("d1"));
    calmly("Discard");
    await waitFor(() => expect(screen.getByText("Nothing waits to be sent.")).toBeInTheDocument());
    expect(screen.getByRole("heading", { name: "Drafts" })).toHaveFocus();
    rerender(<River stands={false} />);
    await waitFor(() => expect(place()).toBeUndefined());
  });

  it("waits for whoever was sent here for a draft that just went", async () => {
    kept = [];
    programs = draftsFake([]);
    resetCoreClientForTest({
      call: (operation: string, input: unknown) => programs.operations[operation](input),
    } as unknown as CoreClient);
    render(<River stands={false} />);
    await settle();
    expect(place()).toBeUndefined();
    act(() => requestedPlaceStore.setState({ placeId: "drafts" }));
    expect(place()?.face.empty).toBe("Nothing waits to be sent.");
  });

  it("is not where Approvals is hidden", async () => {
    await show([draftFixture("d1", { room: TEAM })], [own("Ana")]);
    act(() => homeStore.setState({ home: homeVm({ hiddenViews: ["approval"] }), settled: true }));
    expect(place()).toBeUndefined();
  });

  it("says that a list could not be read, and keeps the rows it had", async () => {
    await show([draftFixture("d1", { room: TEAM })], [own("Ana")]);
    vi.mocked(listPendingDrafts).mockRejectedValue(new Error("locked"));
    fireEvent.focus(window);
    await waitFor(() => expect(place()?.face.note).toContain("may be out of date"), {
      timeout: READ_MS,
    });
    expect(place()?.face.rows).toHaveLength(2);
    vi.mocked(listPendingDrafts).mockImplementation(async () => [...kept]);
    press("Try again");
    await waitFor(() => expect(place()?.face.note).toBeNull());
  });
});

/** The chat of that room, with its real composer. */
function Chat({ stores, room = "!ana:h" }: { stores: Stores; room?: string }) {
  return (
    <ConversationStoresProvider value={stores}>
      <Composer accountId="a" roomId={room} onSend={async () => {}} />
    </ConversationStoresProvider>
  );
}
type Stores = ReturnType<typeof createConversationStores>;
const message = () => screen.getByRole<HTMLTextAreaElement>("textbox", { name: "Message" });
const type = (value: string) => fireEvent.change(message(), { target: { value } });

describe("when the list is true", () => {
  it("has a draft once the chat has written it, and has it no more once the chat emptied it", async () => {
    kept = [];
    programs = draftsFake([]);
    resetCoreClientForTest({
      call: (operation: string, input: unknown) => programs.operations[operation](input),
    } as unknown as CoreClient);
    const stores = createConversationStores();
    render(
      <>
        <River stands={false} />
        <Chat stores={stores} />
      </>,
    );
    await settle();
    expect(place()).toBeUndefined();
    type("S");
    type("See you on Friday");
    await waitFor(() => expect(place()?.reading.text).toBe("1 not sent"));
    expect(kept[0].body).toBe("See you on Friday");
    type("");
    await waitFor(() => expect(place()).toBeUndefined());
  });

  it("is read again as the person comes back to the map", async () => {
    await show([], [own("Ana")]);
    act(() => primaryViewStore.setState({ view: "inbox" }));
    kept = [own("Ana"), own("Ben")];
    act(() => primaryViewStore.setState({ view: RIVER_VIEW }));
    await waitFor(() => expect(place()?.face.rows).toHaveLength(2));
  });

  it.each([
    ["sent", "Enter"],
    ["thrown away", "Backspace"],
  ])("brings back no draft that was %s in Approvals while the list was on its way", async (_, key) => {
    const { rerender } = await show([], [own("Ana"), own("Ben")]);
    act(() => primaryViewStore.setState({ view: "approval" }));
    rerender(<River approvals />);
    const row = await screen.findByRole("button", { name: /Draft in Ana/ });
    await settle();
    // Asked before, answered after.
    let answer = (_: ApprovalDraftVm[]) => {};
    vi.mocked(listPendingDrafts).mockImplementationOnce(
      () => new Promise((resolve) => (answer = resolve)),
    );
    const old = [...kept];
    act(() =>
      accountsStore.setState({
        accounts: [
          { accountId: "a", userId: "@me:h" },
          { accountId: "b", userId: "@me:work" },
        ] as never,
      }),
    );
    restForTest();
    fireEvent.keyDown(row, { key, metaKey: true });
    await waitFor(() => expect(kept.map(({ displayName }) => displayName)).toEqual(["Ben"]));
    await act(async () => answer(old));
    await settle();
    expect(screen.queryByRole("button", { name: /Draft in Ana/ })).toBeNull();
    expect(screen.getByRole("button", { name: /Draft in Ben/ })).toBeInTheDocument();
  });

  it("says in words that a room is not known yet, sends nothing there, and reads its name when it comes", async () => {
    const nameless = own("Ana", { displayName: "!ana:h" });
    await show([], [nameless]);
    expect(place()?.face.rows[0].title).toBe("For a room keeper does not know yet");
    await open(ownRow("a", "!ana:h"));
    expect(document.body).not.toHaveTextContent("!ana:h");
    expect(screen.getByText(ROOM_NOT_KNOWN)).toBeInTheDocument();
    // Nor is it said to be on a network.
    expect(screen.getByRole("article")).not.toHaveTextContent("Matrix");
    expect(button("Send")).toBeDisabled();
    kept = [own("Ana")];
    act(() =>
      roomsStore.setState({
        rooms: [{ accountId: "a", roomId: "!ana:h", displayName: "Ana", network: null }] as never,
      }),
    );
    await waitFor(() => expect(screen.getByText("Drafts › Ana")).toBeInTheDocument(), {
      timeout: READ_MS,
    });
    // It is the same draft, only its name came.
    expect(screen.queryByText(CHANGED_ELSEWHERE)).toBeNull();
    expect(button("Send")).toBeEnabled();
    // Called something else after that, it wants a fresh look.
    kept = [own("Ana", { displayName: "Everybody" })];
    act(() =>
      roomsStore.setState({
        rooms: [
          { accountId: "a", roomId: "!ana:h", displayName: "Everybody", network: null },
        ] as never,
      }),
    );
    await waitFor(() => expect(screen.getByText(CHANGED_ELSEWHERE)).toBeInTheDocument(), {
      timeout: READ_MS,
    });
    expect(button("Send")).toBeDisabled();
    act(() => roomsStore.setState({ rooms: [] }));
  });
});

describe("who may write over what", () => {
  it("hands the words to the chat that opens in the place of the card", async () => {
    const stores = createConversationStores();
    const { rerender } = await show([], [own("Ana")]);
    await open(ownRow("a", "!ana:h"));
    press("Edit");
    write("mine");
    rerender(<Chat stores={stores} />);
    await waitFor(() => expect(message().value).not.toBe(""));
    expect(message()).toHaveValue("mine");
    // And the next letter goes on from there.
    type(`${message().value}!`);
    await waitFor(() => expect(kept[0].body).toBe("mine!"));
  });

  it.each([
    ["the person leaves", "leave"],
    ["keeper quits", "quit"],
  ])("leaves the newer words of the messages window where they are when %s", async (_, how) => {
    const { rerender } = await show([], [own("Ana")]);
    await open(ownRow("a", "!ana:h"));
    press("Edit");
    write("mine");
    // Written there, and nothing told this window.
    kept = [own("Ana", { body: "newer, from the messages window" })];
    if (how === "leave") rerender(<River stands={false} />);
    else {
      await act(async () => {
        await writeAllNow("quit");
      });
    }
    await settle();
    expect(kept[0].body).toBe("newer, from the messages window");
    // The person's own are not lost for it.
    expect(hasKeptDrafts()).toBe(true);
  });

  it("puts a draft back over no newer one, and shows both to whoever opens it", async () => {
    await show([], [own("Ana")]);
    await open(ownRow("a", "!ana:h"));
    calmly("Discard");
    await waitFor(() => expect(kept).toEqual([]));
    kept = [own("Ana", { body: "begun anew" })];
    fireEvent.focus(window);
    await waitFor(() => expect(place()?.face.rows).toHaveLength(1), { timeout: READ_MS });
    act(() => said.mock.calls[0][1].action.onClick());
    await settle();
    expect(kept[0].body).toBe("begun anew");
    expect(hasKeptDrafts()).toBe(true);

    await open(ownRow("a", "!ana:h"));
    expect(screen.getByRole("textbox", { name: "Edit draft for Ana" })).toHaveValue(
      "half a word to Ana",
    );
    expect(screen.getByText(CHANGED_ELSEWHERE)).toBeInTheDocument();
    expect(text()).toBe("begun anew");
    expect(button("Send")).toBeDisabled();
    // Looked at and left again, each is where it was.
    press("All drafts");
    await settle();
    expect(kept[0].body).toBe("begun anew");
    expect(hasKeptDrafts()).toBe(true);
  });

  it.each([
    ["this window does not know of", <River key="map" />],
    ["came while no list is followed", <p key="none">keeper without a River</p>],
  ])("undoes nothing over a newer draft that %s", async (_, page) => {
    const { rerender } = await show([], [own("Ana")]);
    await open(ownRow("a", "!ana:h"));
    calmly("Discard");
    await waitFor(() => expect(said).toHaveBeenCalledTimes(1));
    rerender(page);
    kept = [own("Ana", { body: "begun anew" })];
    act(() => said.mock.calls[0][1].action.onClick());
    await settle();
    expect(kept[0].body).toBe("begun anew");
    expect(hasKeptDrafts()).toBe(true);
  });

  it.each([
    ["the list has", true],
    ["nobody here knows of", false],
  ])("throws no newer text away with an emptied field, one that %s, and shows it", async (_, isKnown) => {
    await show([], [own("Ana")]);
    await open(ownRow("a", "!ana:h"));
    press("Edit");
    write("");
    kept = [own("Ana", { body: "from the messages window" })];
    if (isKnown) {
      fireEvent.focus(window);
      await waitFor(() => expect(screen.getByText(CHANGED_ELSEWHERE)).toBeInTheDocument(), {
        timeout: READ_MS,
      });
    }
    calmly("Done");
    await waitFor(() => expect(text()).toBe("from the messages window"));
    expect(kept[0].body).toBe("from the messages window");
    expect(said).not.toHaveBeenCalledWith("Draft discarded", expect.anything());
    expect(button("Send")).toBeDisabled();
  });

  it.each([
    ["the chat holds another text", "newer"],
    ["the disk refuses them", "refused"],
  ])("keeps the words of a Send that came to nothing though the person left: %s", async (_, why) => {
    const { rerender } = await show([], [own("Ana")]);
    await open(ownRow("a", "!ana:h"));
    press("Edit");
    write("mine");
    let holds = (_: string) => {};
    vi.mocked(loadDraft).mockImplementationOnce(() => new Promise((resolve) => (holds = resolve)));
    if (why === "refused") vi.mocked(saveDraft).mockRejectedValueOnce(new Error("disk full"));
    calmly("Send");
    rerender(<River stands={false} />);
    await act(async () => holds(why === "newer" ? "newer" : "half a word to Ana"));
    await settle();
    expect(sent()).toEqual([]);
    expect(hasKeptDrafts()).toBe(true);
    rerender(<River />);
    await waitFor(() => expect(rowOf(ownRow("a", "!ana:h"))).not.toBeNull());
    await open(ownRow("a", "!ana:h"));
    expect(screen.getByRole("textbox", { name: "Edit draft for Ana" })).toHaveValue("mine");
  });

  it("takes no word and no second press while a discard is under way", async () => {
    await show([], [own("Ana")]);
    await open(ownRow("a", "!ana:h"));
    press("Edit");
    write("mine");
    let deletes = () => {};
    vi.mocked(clearDraft).mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          deletes = () => {
            kept = [];
            resolve(false);
          };
        }),
    );
    calmly("Discard");
    await settle();
    expect(screen.getByRole("textbox", { name: "Edit draft for Ana" })).toHaveAttribute("readonly");
    for (const name of ["Discard", "Send", "Done", "Undo my changes"]) {
      expect(button(name)).toBeDisabled();
    }
    await act(async () => deletes());
    await waitFor(() => expect(said).toHaveBeenCalledWith("Draft discarded", expect.anything()));
    act(() => said.mock.calls[0][1].action.onClick());
    await waitFor(() => expect(kept[0]?.body).toBe("mine"));
  });

  it("tries nothing again at a quit that was refused and then taken back", async () => {
    await show([], [own("Ana")]);
    await open(ownRow("a", "!ana:h"));
    press("Edit");
    write("mine");
    vi.mocked(saveDraft).mockRejectedValueOnce(new Error("disk full"));
    press("Done");
    await waitFor(() => expect(said).toHaveBeenCalled());
    calmly("Undo my changes");
    await act(async () => {
      await writeAllNow("quit");
    });
    await settle();
    expect(kept[0].body).toBe("half a word to Ana");
  });
});

describe("Approvals under the same rule", () => {
  /** Approvals alone, with Ana's row. */
  async function approvals() {
    const { rerender } = await show([], [own("Ana")]);
    act(() => primaryViewStore.setState({ view: "approval" }));
    rerender(<River stands={false} approvals />);
    await settle();
    restForTest();
    return () => screen.getByRole("button", { name: /Draft in Ana/ });
  }
  const send = (row: HTMLElement) => fireEvent.keyDown(row, { key: "Enter", metaKey: true });

  it("sends no text that only now came under the key, and that text once it was there to read", async () => {
    const row = await approvals();
    kept = [own("Ana", { body: "another text" })];
    fireEvent.focus(window);
    await waitFor(() => expect(row()).toHaveTextContent("another text"), { timeout: READ_MS });
    send(row());
    await settle();
    expect(sent()).toEqual([]);
    await act(() => new Promise((resolve) => setTimeout(resolve, 600)));
    send(row());
    await waitFor(() => expect(sent()).toEqual([["a", "!ana:h", "another text"]]));
  });

  it("sends nothing a second time that went from the messages window", async () => {
    const row = await approvals();
    kept = [];
    send(row());
    await waitFor(() => expect(said).toHaveBeenCalledWith(NOT_SENT_CHANGED));
    expect(sent()).toEqual([]);
    await waitFor(() => expect(screen.queryByRole("button", { name: /Draft in Ana/ })).toBeNull());
  });

  it("writes an edit over no text that came under the editor, and keeps it beside", async () => {
    const row = await approvals();
    fireEvent.keyDown(row(), { key: "Enter" });
    const editor = await screen.findByLabelText("Edit draft for Ana");
    fireEvent.change(editor, { target: { value: "mine" } });
    kept = [own("Ana", { body: "from the messages window" })];
    fireEvent.focus(window);
    await act(() => new Promise((resolve) => setTimeout(resolve, 600)));
    fireEvent.keyDown(editor, { key: "Enter" });
    await settle();
    expect(kept[0].body).toBe("from the messages window");
    expect(hasKeptDrafts()).toBe(true);
    await waitFor(() => expect(row()).toHaveTextContent("from the messages window"));
  });
});

describe("a program's draft that was changed", () => {
  const texts = () => untold().flatMap(({ texts }) => texts);
  const edit = () => {
    press("Edit");
    write("mine for the team");
  };

  it.each([
    ["the send is answered first", {}],
    ["the list says first that it went", LIST_FIRST],
  ])("keeps the person's words through a quit, asks about them, and has them again: %s", async (_, order) => {
    const draft = draftFixture("d1", { room: TEAM, text: "a program's" });
    await show([draft], []);
    await open(programRow("d1"));
    edit();
    expect(editCounts().kinds).toEqual(["message"]);
    const [text] = texts();
    expect(text).toMatchObject({ text: "mine for the team", baseText: "a program's" });
    expect(text.name).toBe("Message for Team, from a program");

    // keeper is started again, and Rust offers what it kept.
    cleanup();
    resetDraftedForTest();
    resetKeptTextsForTest();
    await show([draft], [], order);
    await open(programRow("d1"));
    restForTest();
    act(() => setOffers({ turn: 7, texts: [text] }));
    await waitFor(() => expect(document.body).toHaveTextContent("mine for the team"));
    expect(keptTextsStore.getState().offers).toEqual([]);
    // Another text came under the pointer: a press on its way to the first one sends nothing.
    press("Send");
    await settle();
    expect(sent()).toEqual([]);
    calmly("Send");
    await waitFor(() => expect(sent()).toEqual([["a", "!team:h", "mine for the team", TEAM]]));
    await waitFor(() => expect(programs.steps).toEqual(["d1 sending", "d1 sent"]));
    await act(() => new Promise((resolve) => setTimeout(resolve, 500)));
    // Sent, they wait nowhere any more: neither to be told, nor among the unsaved texts.
    expect(texts()).toEqual([]);
    expect(keptTextsStore.getState().offers).toEqual([]);
  });

  it.each([
    ["the discard is answered first", {}],
    ["the list says first that it went", LIST_FIRST],
  ])("leaves no words of a draft the person threw away: %s", async (_, order) => {
    act(() => setOffers({ turn: 7, texts: [] }));
    await show([draftFixture("d1", { room: TEAM })], [], order);
    await open(programRow("d1"));
    edit();
    calmly("Discard");
    await waitFor(() => expect(programs.steps).toEqual(["d1 discarded"]));
    await act(() => new Promise((resolve) => setTimeout(resolve, 500)));
    expect(texts()).toEqual([]);
    expect(keptTextsStore.getState().offers).toEqual([]);
  });

  it("has the same in Approvals, whose card it is", async () => {
    const { rerender } = await show([draftFixture("d1", { room: TEAM })], []);
    act(() => primaryViewStore.setState({ view: "approval" }));
    rerender(<River stands={false} approvals />);
    await screen.findByRole("article");
    edit();
    expect(texts()).toMatchObject([{ text: "mine for the team" }]);
    calmly("Undo my changes");
    expect(texts()).toEqual([]);
  });

  it("leaves the words with the unsaved texts when the draft goes by itself", async () => {
    act(() => setOffers({ turn: 7, texts: [] }));
    await show([draftFixture("d1", { room: TEAM })], []);
    await open(programRow("d1"));
    edit();
    // Another page of keeper's threw it away.
    await act(async () => {
      await programs.operations["messages.settle"]({ draft: "d1", step: "discarded" });
    });
    await waitFor(() => expect(screen.queryByRole("article")).toBeNull());
    expect(keptTextsStore.getState().offers).toMatchObject([{ text: "mine for the team" }]);
  });
});
