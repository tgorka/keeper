/**
 * People on the map (companion E05 S6; E05-REQ-04, E05-REQ-05, INV-5): what the place says of a
 * drive's people and of one of them, by hand and by keyboard; and the feed, which reads nothing while
 * nobody sees the place, asks the companion nothing while it is off, and never says "none" of what
 * was not read.
 */
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import axe from "axe-core";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useStore } from "zustand";

vi.mock("sonner", () => ({ toast: Object.assign(vi.fn(), { error: vi.fn() }) }));
vi.mock("@/lib/open-room", () => ({ openRoom: vi.fn() }));
vi.mock("@/lib/people/sessions", () => ({ sessionsOf: vi.fn() }));
vi.mock("@/lib/ipc/messenger/people", () => ({ peopleRooms: vi.fn() }));
vi.mock("@/lib/ipc/client", async (original) => ({
  ...(await original<typeof import("@/lib/ipc/client")>()),
  companionOpen: vi.fn(async () => true),
  frontendErrorReport: vi.fn(async () => undefined),
  wireSettingsGet: vi.fn(),
}));

import type { PlaceVm } from "@/components/graph-journey/places/contract";
import { placeKey, pointerStep } from "@/components/graph-journey/places/keys";
import { PlaceStone } from "@/components/graph-journey/places/place-stone";
import { VisitControls } from "@/components/graph-journey/places/visit-controls";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import { type AccountVm, companionOpen, frontendErrorReport } from "@/lib/ipc/client";
import { peopleRooms } from "@/lib/ipc/messenger/people";
import { openRoom } from "@/lib/open-room";
import type { Person, SessionLinks } from "@/lib/people/contract";
import { sessionsOf } from "@/lib/people/sessions";
import {
  type About,
  choosePerson,
  type DrivePeople,
  HANDLES_MOST,
  NOTHING_KNOWN,
  peopleStore,
  ROOMS_UNREAD,
  resetPeopleForTest,
} from "@/lib/people/store";
import { accountStatusStore } from "@/lib/stores/account-status";
import { accountsStore } from "@/lib/stores/accounts";
import { resetCompanionForTest } from "@/lib/stores/companion";
import { companionPage, companionProject, companionThread } from "../../../dev/companion-fixture";
import { peopleRoomsFake } from "../../../dev/messenger/people";
import {
  CHANGED_WAIT_MS,
  LOOK_AGAIN_MS,
  type PeopleGo,
  PeoplePlace,
  type PeoplePlaceState,
  peopleVm,
} from "./people";
import { publishedStore, publishPlace, showPlaces } from "./published";

const SERVER = "https://hq.example";
const ADA_HANDLES = [
  "matrix:u/ada:example.org",
  "slack:T0HARBOR/U0ADA",
  "mailto:ada@example.org",
  "harbour radio 12",
];
const person = (name: string, handles: string[], domain = "harbor"): Person => ({
  domain,
  node: `n-${name.toLowerCase()}`,
  name,
  handles,
});
const ADA = person("Ada", ADA_HANDLES);
const BO = person("Bo", ["matrix:u/bo:example.org"]);
const drive = (
  domain: string,
  people: Person[],
  parts: Partial<DrivePeople> = {},
): DrivePeople => ({
  server: SERVER,
  domain,
  people,
  more: false,
  failed: null,
  ...parts,
});
const session = (title: string, parts: Partial<SessionLinks> = {}): SessionLinks => ({
  domain: "harbor",
  node: `s-${title}`,
  title,
  active: true,
  rooms: [],
  people: ["people/ada.md"],
  projects: [companionProject("harbor", "", "").key],
  ...parts,
});

const deeds = () =>
  ({
    drive: vi.fn(),
    person: vi.fn(),
    narrow: vi.fn(),
    room: vi.fn(),
    conversation: vi.fn(),
    file: vi.fn(async () => null),
    copy: vi.fn(async () => null),
    again: vi.fn(async () => null),
  }) satisfies PeopleGo;

const known = (parts: Partial<About> = {}): About => ({
  path: "people/ada.md",
  rooms: { value: peopleRoomsFake(ADA_HANDLES), failed: null },
  sessions: { value: [session("Plan"), session("Ferry", { active: false })], failed: null },
  conversations: {
    value: { rows: [companionThread("Dates", { updatedAtMs: 5 })], more: false },
    failed: null,
  },
  ...parts,
});
const stateOf = (parts: Partial<PeoplePlaceState> = {}): PeoplePlaceState => ({
  domain: null,
  chosen: null,
  name: "",
  drives: [drive("harbor", [ADA, BO])],
  failed: null,
  about: NOTHING_KNOWN,
  accounts: [{ accountId: "acct-1", userId: "@me:example.org", up: true }],
  messages: null,
  go: deeds(),
  ...parts,
});
function here(parts: Partial<PeoplePlaceState> = {}): PlaceVm {
  const place = peopleVm(stateOf(parts));
  if (place === null) throw new Error("People is not on the map");
  return place;
}
const says = (place: PlaceVm) => place.face.rows.map(({ title, detail }) => [title, detail]);
const rowOf = (place: PlaceVm | undefined, id: string) =>
  place?.face.rows.find((row) => row.id === id);

describe("the people of a drive", () => {
  it("is no place while no drive here is known to hold a person", () => {
    expect(peopleVm(stateOf({ drives: null }))).toBeNull();
    expect(peopleVm(stateOf({ drives: [] }))).toBeNull();
    expect(peopleVm(stateOf({ drives: [drive("harbor", [])] }))).toBeNull();
  });

  it("stands where a drive could not be read, says so and offers to try again", async () => {
    const failed = "The people of harbor could not be read.";
    const go = deeds();
    const place = here({ drives: [drive("harbor", [], { failed })], go });
    expect(place.reading).toMatchObject({ tone: "warn", text: "Not checked" });
    expect([place.face.rows, place.face.empty]).toEqual([[], failed]);
    await place.face.acts.find(({ label }) => label === "Try again")?.run();
    expect(go.again).toHaveBeenCalled();
    const none = here({ drives: null, failed: "The drives of this device could not be read." });
    expect(none.face.empty).toBe("The drives of this device could not be read.");
    // Another drive's people are listed all the same, and it is still offered.
    const some = here({ drives: [drive("harbor", [ADA]), drive("club", [], { failed })] });
    expect(some.face.rows).toHaveLength(1);
    expect(some.face.acts.map(({ label }) => label)).toEqual(["Try again"]);
  });

  it("lists each by name with their addresses beside it", () => {
    const place = here();
    expect(place.reading.text).toBe("2 people");
    expect(says(place)).toEqual([
      [
        "Ada",
        "4 addresses: matrix:u/ada:example.org, slack:T0HARBOR/U0ADA, mailto:ada@example.org",
      ],
      ["Bo", "matrix:u/bo:example.org"],
    ]);
    expect(here({ drives: [drive("harbor", [person("Dot", [])])] }).reading.text).toBe("1 person");
    expect(says(here({ drives: [drive("harbor", [person("Dot", [])])] }))).toEqual([
      ["Dot", "No address"],
    ]);
  });

  it("offers the drives, and shows two people where two notes share a handle", () => {
    const go = deeds();
    const also = person("Ada", ADA_HANDLES, "family");
    const drives = [drive("harbor", [ADA, BO]), drive("family", [also])];
    const place = here({ drives, go });
    expect(place.reading.text).toBe("3 people");
    expect(place.face.choices?.[0]).toMatchObject({
      label: "Drive",
      value: "harbor",
      options: [{ label: "harbor 2" }, { label: "family 1" }],
    });
    place.face.choices?.[0].choose("family");
    expect(go.drive).toHaveBeenCalledWith("family");
    const other = here({ drives, domain: "family" });
    expect(other.face.rows.map(({ title, drive: at }) => [title, at?.domain])).toEqual([
      ["Ada", "family"],
    ]);
    const ids = [...place.face.rows, ...other.face.rows].map(({ id }) => id);
    expect(new Set(ids).size).toBe(3);
  });

  it("narrows by every word of a name, whatever its case and marks", () => {
    const people = [person("Żółta Łódka", []), person("Zofia", []), ADA];
    const named = (name: string) =>
      here({ drives: [drive("harbor", people)], name }).face.rows.map(({ title }) => title);
    expect(named("lod zolt")).toEqual(["Żółta Łódka"]);
    expect(named("  ")).toHaveLength(3);
    const none = here({ name: "nobody" });
    expect(none.face.rows).toEqual([]);
    expect(none.face.empty).toBe("Nobody in harbor is called that.");
  });

  it("says which drive could not be read, and when it lists only the first of many", () => {
    const failed = "The people of club could not be read.";
    const place = here({ drives: [drive("harbor", [ADA]), drive("club", [], { failed })] });
    expect(place.face.note).toBe(failed);
    expect(place.face.choices?.[0].options[1]).toMatchObject({ id: "club", off: failed });
    const many = here({ drives: [drive("harbor", [ADA], { more: true })] });
    expect(many.reading.text).toBe("Over 1 person");
    expect(many.face.note).toContain("these are of the first 1,000");
  });
});

describe("one person", () => {
  it("shows their note, rooms, sessions and conversations, each with what it is", () => {
    const place = here({ chosen: ADA, about: known() });
    expect(place.face.lead).toBe(
      "Ada, 4 addresses: @ada:example.org, slack:T0HARBOR/U0ADA, ada@example.org, harbour radio 12",
    );
    expect(says(place)).toEqual([
      ["Their note", "people/ada.md"],
      ["@ada:example.org", "Matrix, 3 rooms"],
      ["Ada", "Chat with @ada:example.org"],
      ["Harbor crew", "Room"],
      ["Winter timetable", "Room"],
      ["slack:T0HARBOR/U0ADA", "Slack, 1 room"],
      ["berths", "Room, Slack"],
      ["ada@example.org", "Mail, which keeper does not send"],
      ["harbour radio 12", "keeper does not read this address"],
      ["Sessions", "2"],
      ["Plan", "Active session"],
      ["Ferry", "Archived session"],
      ["Conversations", "1"],
      ["Dates", "Conversation in Harbor plan"],
    ]);
    expect(place.face.note).toBe("Rooms of more than 20 people are not listed.");
    expect(new Set(place.face.rows.map(({ id }) => id)).size).toBe(place.face.rows.length);
  });

  it("draws an edge to their note's stone, and only while they are chosen", () => {
    const link = "keeper://d/harbor/node/n-ada";
    const place = here({ chosen: ADA, about: known(), messages: "All read" });
    expect(place.ties).toEqual([{ link, verb: "Shows" }]);
    expect(place.face.links).toMatchObject([
      { title: "Ada", detail: "@ada:example.org", target: { to: "node", link } },
      { title: "Messages", target: { to: "place", id: "messages" } },
    ]);
    expect(rowOf(place, "note")?.target).toEqual({ to: "node", link });
    expect(here().ties).toEqual([]);
  });

  it("shows the address of another beside a name that lies", () => {
    const forged = person("Ada", ["matrix:u/bo:example.org"]);
    const about = known({ rooms: { value: peopleRoomsFake(forged.handles), failed: null } });
    const listed = here({ drives: [drive("harbor", [forged])] });
    expect(says(listed)).toEqual([["Ada", "matrix:u/bo:example.org"]]);
    const place = here({ chosen: forged, about });
    expect(place.face.lead).toBe("Ada: @bo:example.org");
    expect(place.face.links[0]).toMatchObject({ title: "Ada", detail: "@bo:example.org" });
    expect(says(place)).toContainEqual(["Bo", "Chat with @bo:example.org"]);
  });

  it("leaves the address its room beside a name that is long or hides something", () => {
    const long = person(`\u202E${"A".repeat(400)}`, ["matrix:u/bo:example.org"]);
    const { lead } = here({
      chosen: long,
      about: known({ rooms: { value: null, failed: null } }),
    }).face;
    expect(lead).toMatch(/^\uFFFDA{46}…: matrix:u\/bo:example\.org$/);
  });

  it("marks an address of unusual letters, and spells the whole of it where it is copied", () => {
    const alike = "@\u0430na:example.org";
    const long = `@${"a".repeat(80)}:example.org`;
    const rooms = {
      value: [alike, long].map((address) => ({
        ...peopleRoomsFake(["matrix:u/bo:example.org"])[0],
        handle: address,
        address,
      })),
      failed: null,
    };
    const go = deeds();
    const place = here({ chosen: person("Ana", [alike, long]), about: known({ rooms }), go });
    const [, first, spelled, chat] = place.face.rows;
    expect(first).toMatchObject({
      title: "@\\u{430}na:example.org",
      detail: "Unusual letters, Matrix, 1 room",
      tone: "warn",
    });
    expect(spelled).toMatchObject({ title: "@\\u{430}na:example.org", inset: true });
    expect(chat.detail).toBe("Chat with @\\u{430}na:example.org");
    const lines = place.face.rows.filter(({ id }) => id.startsWith("spelled:1:"));
    expect(lines.map(({ title }) => title).join("")).toBe(long);
    expect(lines[1].detail).toBe("As it is spelled, 2 of 3");
    expect(rowOf(place, "handle:1")?.detail).toBe("Matrix, 1 room");
    // Nowhere does the letter stand as it looks.
    const listed = here({ drives: [drive("harbor", [person("Ana", [alike])])] });
    expect(JSON.stringify([place.face, listed.face])).not.toContain("\u0430");
    // What is copied is the address itself.
    first.acts?.[0].run();
    expect(go.copy).toHaveBeenCalledWith(alike);
  });

  it("says that rooms were not read or only sound like theirs, instead of none", () => {
    const [read] = peopleRoomsFake(["matrix:u/ada:example.org"]);
    const rooms = {
      value: [{ ...read, rooms: [], unread: 2, unproven: 1 }],
      failed: null,
    };
    const place = here({ chosen: ADA, about: known({ rooms }) });
    expect(says(place)).toContainEqual(["@ada:example.org", "Matrix, no room found so far"]);
    expect(says(place)).toContainEqual([
      "2 more rooms may have them",
      "This device does not know enough of them",
    ]);
    expect(says(place)).toContainEqual([
      "1 room with a like name",
      "Nothing there shows that it is them",
    ]);
    expect(place.face.note).toContain("Some rooms could not be read: more may be theirs.");
  });

  it("says that a wrong address finds nothing, and which one is the person's own", () => {
    const rooms = (address: string) => ({
      value: [
        { handle: address, kind: "matrix" as const, address, rooms: [], unread: 0, unproven: 0 },
      ],
      failed: null,
    });
    const chosen = person("Cy", ["@nobody:example.org"]);
    const detail = (address: string, parts: Partial<PeoplePlaceState> = {}) =>
      rowOf(here({ chosen, about: known({ rooms: rooms(address) }), ...parts }), "handle:0")
        ?.detail;
    expect(detail("@nobody:example.org")).toBe("Matrix, no room with this address");
    expect(detail("@me:example.org")).toBe("Matrix, your own address");
    expect(detail("@nobody:example.org", { accounts: [] })).toBe(
      "Matrix, no chat account is on this device",
    );
  });

  it("says which account was not looked through, and never that it has no room", () => {
    const accounts = [
      { accountId: "acct-1", userId: "@me:example.org", up: true },
      { accountId: "acct-2", userId: "@work:example.org", up: false },
    ];
    const rooms = {
      value: [
        {
          handle: "@cy:h",
          kind: "matrix" as const,
          address: "@cy:h",
          rooms: [],
          unread: 0,
          unproven: 0,
        },
      ],
      failed: null,
    };
    const place = here({ chosen: person("Cy", ["@cy:h"]), about: known({ rooms }), accounts });
    expect(rowOf(place, "handle:0")?.detail).toBe("Matrix, no room found so far");
    expect(place.face.note).toContain(
      "Not looked through, as it is not up yet: @work:example.org.",
    );
  });

  it("says beside the person that their drive could not be read again", () => {
    const failed = "The people of harbor could not be read.";
    const drives = [drive("harbor", [ADA], { failed })];
    expect(here({ drives, chosen: ADA, about: known() }).face.note).toContain(failed);
    const emptied = [drive("harbor", [], { failed }), drive("family", [ADA])];
    expect(here({ drives: emptied, domain: "harbor" }).face.empty).toBe(failed);
  });

  it("claims no more than it looked through", () => {
    const conversations = { value: { rows: [], more: true }, failed: null };
    const place = here({ chosen: ADA, about: known({ conversations }) });
    expect(rowOf(place, "conversations")?.detail).toBe("None among the newest");
  });

  it("says which part could not be read, and offers to try again; never that there is none", async () => {
    const go = deeds();
    const about = known({
      path: null,
      rooms: { value: null, failed: ROOMS_UNREAD },
      sessions: { value: null, failed: "Not in this version." },
      conversations: { value: null, failed: "The companion server is not running on this device." },
    });
    const place = here({ chosen: BO, about, go });
    expect(says(place)).toEqual([
      ["Their note", "In harbor"],
      ["matrix:u/bo:example.org", ROOMS_UNREAD],
      ["Sessions", "Not in this version."],
      ["Conversations", "The companion server is not running on this device."],
    ]);
    expect(JSON.stringify(place.face)).not.toMatch(/\bNo |\bNone\b/);
    await place.face.acts.find(({ id }) => id === "again")?.run();
    expect(go.again).toHaveBeenCalled();
    const reading = here({ chosen: BO, about: NOTHING_KNOWN });
    expect(says(reading)).toContainEqual(["matrix:u/bo:example.org", "Looking for rooms"]);
    expect(says(reading)).toContainEqual(["Sessions", "Reading"]);
  });

  it("speaks of no conversation while the companion is off", () => {
    const place = here({ chosen: ADA, about: known({ conversations: null }) });
    expect(JSON.stringify(place.face)).not.toMatch(/conversation/i);
  });

  it("says which account a room is on where there are several", () => {
    const accounts = [
      { accountId: "acct-1", userId: "@me:example.org", up: true },
      { accountId: "acct-2", userId: "@work:example.org", up: true },
    ];
    const place = here({ chosen: ADA, about: known(), accounts });
    expect(says(place)).toContainEqual(["Harbor crew", "Room, as @me:example.org"]);
  });

  it("opens each where it is read", async () => {
    const go = deeds();
    const saved = "keeper://d/harbor/path/a.md";
    const conversations = {
      value: { rows: [companionThread("t", { saved })], more: true },
      failed: null,
    };
    const place = here({ chosen: ADA, about: known({ conversations }), go });
    const run = (id: string) => {
      const target = rowOf(place, id)?.target;
      if (target?.to === "elsewhere") target.run();
      return target;
    };
    run("room:0:acct-1:!harbor:example.org");
    expect(go.room).toHaveBeenCalledWith({ accountId: "acct-1", roomId: "!harbor:example.org" });
    run("thread:t");
    expect(go.conversation).toHaveBeenCalledWith("t");
    expect(run("session:harbor/s-Plan")).toEqual({
      to: "node",
      link: "keeper://d/harbor/node/s-Plan",
    });
    await rowOf(place, "thread:t")?.acts?.[0].run();
    expect(go.file).toHaveBeenCalledWith(saved);
    await rowOf(place, "handle:0")?.acts?.[0].run();
    expect(go.copy).toHaveBeenCalledWith("@ada:example.org");
    place.face.acts[0].run();
    expect(go.person).toHaveBeenCalledWith(null);
    expect(place.face.note).toContain("Only the newest conversations were looked through.");
  });

  it("carries typed nodeRef on People list rows, chosen face, Their note, bank link, and sessions (story 3.4)", () => {
    const listed = here();
    expect(rowOf(listed, "person:harbor/n-ada")?.nodeRef).toEqual({
      server: SERVER,
      domain: "harbor",
      nodeId: "n-ada",
      title: "Ada",
    });

    const chosen = here({ chosen: ADA, about: known() });
    // Chosen face & "Their note" row carry the person's name ("Ada"), never "Their note".
    expect(chosen.face.nodeRef).toEqual({
      server: SERVER,
      domain: "harbor",
      nodeId: "n-ada",
      title: "Ada",
    });
    expect(rowOf(chosen, "note")?.title).toBe("Their note");
    expect(rowOf(chosen, "note")?.nodeRef).toEqual({
      server: SERVER,
      domain: "harbor",
      nodeId: "n-ada",
      title: "Ada",
    });
    expect(chosen.face.links[0]?.nodeRef).toEqual({
      server: SERVER,
      domain: "harbor",
      nodeId: "n-ada",
      title: "Ada",
    });
    expect(rowOf(chosen, "session:harbor/s-Plan")?.nodeRef).toEqual({
      server: SERVER,
      domain: "harbor",
      nodeId: "s-Plan",
      title: "Plan",
    });
    // Handle, room, and conversation rows carry no nodeRef.
    expect(rowOf(chosen, "handle:0")?.nodeRef).toBeUndefined();
    expect(rowOf(chosen, "room:0:acct-1:!harbor:example.org")?.nodeRef).toBeUndefined();
    expect(rowOf(chosen, "thread:Dates")?.nodeRef).toBeUndefined();
  });
});

describe("People's stone", () => {
  const stone = (place: PlaceVm) =>
    render(
      <ul aria-label="Stones">
        <PlaceStone
          place={place}
          bounds={{ left: 0, top: 0, width: 615, height: 540 }}
          cutout="outcrop-water"
          onlyFresh={false}
          onOnlyFresh={() => {}}
          pin={null}
          returnedTo={null}
          onRow={() => {}}
          onTarget={(target) => target.to === "elsewhere" && target.run()}
          driveOf={() => undefined}
        />
      </ul>,
    );
  afterEach(cleanup);

  it.each([
    ["the list", { drives: [drive("harbor", [ADA, BO]), drive("family", [ADA])] }],
    ["one person", { chosen: ADA, about: known() }],
  ])("names every row and act of %s, and each is reached by the keyboard", async (_, parts) => {
    stone(here(parts));
    const { violations } = await axe.run(screen.getByRole("list", { name: "Stones" }));
    expect(violations.map(({ id, nodes }) => [id, nodes[0]?.html])).toEqual([]);
    const face = screen.getByRole("group", { name: "People" });
    const controls = [
      ...within(face).queryAllByRole("button"),
      ...within(face).getAllByRole("link"),
      ...within(face).queryAllByRole("textbox"),
      ...within(face).queryAllByRole("radio", { checked: true }),
    ];
    expect(controls.length).toBeGreaterThan(3);
    for (const control of controls) {
      control.focus();
      expect(control, control.outerHTML.slice(0, 120)).toHaveFocus();
      expect(control.tabIndex).toBe(0);
      expect(control).toHaveAccessibleName();
    }
  });

  it("chooses a person and narrows the list by the keyboard", () => {
    const go = deeds();
    stone(here({ go }));
    const bo = screen.getByRole("link", { name: /^Bo.*bo:example\.org/ });
    fireEvent.keyDown(bo, { key: "Enter" });
    expect(go.person).toHaveBeenCalledWith(BO);
    fireEvent.change(screen.getByRole("textbox", { name: "Name" }), { target: { value: "ad" } });
    expect(go.narrow).toHaveBeenCalledWith("ad");
  });
});

// ── The feed ─────────────────────────────────────────────────────────────────────────────────

const focused = () => screen.getByRole("heading", { name: "People" });

/** The map as far as Back goes, of its own parts: they are what the feed has to hear. */
function River({ onBack, away = false }: { onBack(): void; away?: boolean }) {
  const people = useStore(publishedStore, ({ places }) => places.find(({ id }) => id === "people"));
  return (
    <>
      <PeoplePlace />
      {/* biome-ignore lint/a11y/noStaticElementInteractions: as the map hears its keys. */}
      <div
        className="journey-view"
        onKeyDown={(event) => placeKey(event.nativeEvent)?.type === "back" && onBack()}
        onMouseUp={(event) => pointerStep(event.nativeEvent)?.type === "back" && onBack()}
      >
        <VisitControls back="Work" forward={null} onBack={onBack} onForward={() => {}} />
        {people !== undefined && !away && (
          <ul aria-label="Stones">
            <PlaceStone
              place={people}
              bounds={{ left: 0, top: 0, width: 615, height: 540 }}
              cutout="outcrop-water"
              onlyFresh={false}
              onOnlyFresh={() => {}}
              pin={null}
              returnedTo={null}
              onRow={() => {}}
              onTarget={() => {}}
              driveOf={() => undefined}
            />
          </ul>
        )}
      </div>
    </>
  );
}

const place = () => publishedStore.getState().places.find(({ id }) => id === "people");
const later = (ms = 0) => act(() => vi.advanceTimersByTimeAsync(ms));

describe("the People feed", () => {
  let calls: string[] = [];
  let held: Record<string, Person[] | Error>;
  let ticks: Map<string, () => void>;
  let stopped = 0;
  const count = (operation: string) => calls.filter((one) => one === operation).length;
  const threads = vi.fn((_: { shelf: string }): unknown => companionPage([]));

  const cell = (value: unknown, nodes: unknown[] = []) => ({ value, nodes, text: "", kind: "map" });
  const answer = (operation: string, input: never): unknown => {
    const { target } = input as { target: { domain: string } };
    switch (operation) {
      case "app.domains":
        return { domains: Object.keys(held).map((domain) => ({ server: SERVER, domain })) };
      case "graph.cypher": {
        const people = held[target.domain];
        if (people instanceof Error) throw people;
        const rows = people.map(({ node, name, handles }) => [
          cell(node, [{ node: { id: node, title: name } }]),
          cell({ handles }),
        ]);
        return { ok: true, rows, truncated: false };
      }
      case "graph.view_node":
        return { locator: null, parent: null, properties: [] };
      case "companion.threads":
        return threads(input);
      default:
        throw new Error(`nobody asks ${operation}`);
    }
  };

  beforeEach(() => {
    vi.useFakeTimers();
    calls = [];
    held = { harbor: [ADA, BO], family: [person("Ada", ADA_HANDLES, "family")] };
    ticks = new Map();
    stopped = 0;
    threads.mockReset().mockReturnValue(companionPage([]));
    vi.mocked(frontendErrorReport).mockClear();
    vi.mocked(sessionsOf).mockReset().mockResolvedValue([]);
    vi.mocked(peopleRooms)
      .mockReset()
      .mockImplementation(async (handles) => peopleRoomsFake(handles));
    accountsStore
      .getState()
      .hydrateAll([{ accountId: "acct-1", userId: "@me:example.org" } as AccountVm]);
    accountStatusStore.getState().setStatus("acct-1", "online");
    resetPeopleForTest();
    resetCompanionForTest(false);
    resetCoreClientForTest({
      call: async (operation: string, input: never) => {
        calls.push(operation);
        return answer(operation, input);
      },
      watch: (_: string, { target }: { target: { domain: string } }, on: { onEvent(): void }) => {
        ticks.set(target.domain, on.onEvent);
        return {
          started: Promise.resolve(),
          stop() {
            stopped += 1;
            ticks.delete(target.domain);
          },
        };
      },
    } as unknown as CoreClient);
  });
  afterEach(() => {
    cleanup();
    act(() => {
      showPlaces([]);
      publishPlace("messages", null);
      accountsStore.getState().clear();
      accountStatusStore.getState().reset();
    });
    resetPeopleForTest();
    resetCompanionForTest();
    resetCoreClientForTest();
    vi.useRealTimers();
  });

  it("is loading until its drives were looked at, and then no place where nobody is", async () => {
    held = { harbor: [] };
    render(<PeoplePlace />);
    expect(place()?.reading.text).toBe("Loading");
    await later();
    expect(place()).toBeUndefined();
  });

  it("looks once for whether there is a place, and follows the drives only while it is seen", async () => {
    render(<PeoplePlace />);
    await later(600_000);
    expect(place()?.reading.text).toBe("3 people");
    expect([count("app.domains"), count("graph.cypher")]).toEqual([1, 2]);
    expect(ticks.size).toBe(0);

    act(() => showPlaces(["people"]));
    await later();
    expect([...ticks.keys()].sort()).toEqual(["family", "harbor"]);
    calls = [];
    held.harbor = [ADA];
    act(() => {
      ticks.get("harbor")?.();
      ticks.get("harbor")?.();
    });
    await later(CHANGED_WAIT_MS);
    expect(place()?.reading.text).toBe("2 people");
    expect(count("app.domains")).toBe(1);

    act(() => showPlaces(["messages"]));
    expect(stopped).toBe(2);
    calls = [];
    await later(600_000);
    expect(calls).toEqual([]);
  });

  it("shows a person chosen, reads them again when their drive changed, and lets go of one who left", async () => {
    render(<PeoplePlace />);
    act(() => showPlaces(["people"]));
    await later();
    act(() => choosePerson(ADA));
    await later();
    expect(vi.mocked(peopleRooms)).toHaveBeenLastCalledWith(ADA_HANDLES);
    expect(rowOf(place(), "handle:0")?.detail).toBe("Matrix, 3 rooms");
    const room = rowOf(place(), "room:0:acct-1:!ada:example.org")?.target;
    if (room?.to === "elsewhere") room.run();
    expect(openRoom).toHaveBeenCalledWith({ accountId: "acct-1", roomId: "!ada:example.org" });

    held.harbor = [{ ...ADA, handles: ["matrix:u/bo:example.org"] }, BO];
    act(() => ticks.get("harbor")?.());
    await later(CHANGED_WAIT_MS);
    expect(place()?.face.lead).toBe("Ada: @bo:example.org");
    held.harbor = [BO];
    act(() => ticks.get("harbor")?.());
    await later(CHANGED_WAIT_MS);
    expect(peopleStore.getState().chosen).toBeNull();
    expect(place()?.ties).toEqual([]);
  });

  it("drops the answer about one person when another was chosen, or their handles changed", async () => {
    const answers: (() => void)[] = [];
    vi.mocked(peopleRooms).mockImplementation(
      (handles) =>
        new Promise((resolve) => {
          answers.push(() => resolve(peopleRoomsFake(handles)));
        }),
    );
    render(<PeoplePlace />);
    act(() => showPlaces(["people"]));
    await later();
    act(() => choosePerson(ADA));
    await later();
    act(() => choosePerson(BO));
    await later();
    act(() => answers[0]());
    await later();
    expect(place()?.face.lead).toBe("Bo: matrix:u/bo:example.org");
    expect(rowOf(place(), "handle:0")?.detail).toBe("Looking for rooms");
    act(() => answers[1]());
    await later();
    expect(place()?.face.lead).toBe("Bo: @bo:example.org");

    held.harbor = [ADA, { ...BO, handles: ["mailto:ada@example.org"] }];
    act(() => ticks.get("harbor")?.());
    await later(CHANGED_WAIT_MS);
    expect(rowOf(place(), "handle:0")?.detail).toBe("Looking for rooms");
    act(() => answers[2]());
    await later();
    expect(place()?.face.lead).toBe("Bo: ada@example.org");
  });

  it("looks for rooms again when an account came up, and not when only a drive changed", async () => {
    render(<PeoplePlace />);
    act(() => showPlaces(["people"]));
    act(() => choosePerson(ADA));
    await later();
    expect(peopleRooms).toHaveBeenCalledTimes(1);
    act(() => ticks.get("harbor")?.());
    await later(CHANGED_WAIT_MS);
    expect(peopleRooms).toHaveBeenCalledTimes(1);
    expect(vi.mocked(sessionsOf).mock.calls.length).toBeGreaterThan(1);
    act(() =>
      accountsStore
        .getState()
        .addAccount({ accountId: "acct-2", userId: "@work:example.org" } as AccountVm),
    );
    await later();
    expect(place()?.face.note).toContain("@work:example.org");
    const asked = vi.mocked(peopleRooms).mock.calls.length;
    act(() => accountStatusStore.getState().setStatus("acct-2", "online"));
    await later();
    expect(vi.mocked(peopleRooms).mock.calls.length).toBe(asked + 1);
    expect(place()?.face.note).not.toContain("@work:example.org");
  });

  it("asks the companion nothing while it is off", async () => {
    vi.mocked(sessionsOf).mockResolvedValue([session("Plan")]);
    render(<PeoplePlace />);
    act(() => showPlaces(["people"]));
    act(() => choosePerson(ADA));
    await later(60_000);
    expect(rowOf(place(), "sessions")?.detail).toBe("1");
    expect(calls.filter((operation) => operation.startsWith("companion."))).toEqual([]);
    expect(rowOf(place(), "conversations")).toBeUndefined();
  });

  it("goes on with no reading once it is of no use to anybody", async () => {
    const plan = [session("Plan")];
    const pages = () => count("companion.threads");
    // Every page says that there is another, and the test answers each by hand.
    const answers: (() => void)[] = [];
    threads.mockImplementation(
      () =>
        new Promise((resolve) => {
          answers.push(() => resolve(companionPage([], { nextCursor: "more" })));
        }),
    );
    vi.mocked(sessionsOf).mockResolvedValue(plan);
    render(<PeoplePlace />);
    const begin = async () => {
      act(() => resetCompanionForTest(true));
      act(() => showPlaces(["people"]));
      act(() => choosePerson(ADA));
      await later();
      const asked = pages();
      expect(asked).toBeGreaterThan(0);
      return asked;
    };
    const goOn = async () => {
      act(() => {
        for (const answer of answers.splice(0)) answer();
      });
      await later();
    };
    let asked = await begin();
    await goOn();
    expect(pages()).toBe(asked + 1);

    // Another person, who is in no session.
    vi.mocked(sessionsOf).mockResolvedValue([]);
    act(() => choosePerson(BO));
    await later();
    asked = pages();
    await goOn();
    expect(pages()).toBe(asked);

    // Nobody sees the place any more.
    vi.mocked(sessionsOf).mockResolvedValue(plan);
    asked = await begin();
    act(() => showPlaces([]));
    await goOn();
    expect(pages()).toBe(asked);

    // The companion was switched off.
    asked = await begin();
    vi.mocked(sessionsOf).mockReturnValue(new Promise(() => {}));
    act(() => resetCompanionForTest(false));
    await goOn();
    expect(pages()).toBe(asked);
  });

  it("asks nothing more of a drive for a person who was left", async () => {
    let show: (view: unknown) => void = () => {};
    const call = vi.fn();
    const before = answer;
    resetCoreClientForTest({
      call: async (operation: string, input: never) => {
        call(operation);
        if (operation !== "graph.view_node") return before(operation, input);
        return await new Promise((resolve) => {
          show = resolve;
        });
      },
      watch: () => ({ started: Promise.resolve(), stop() {} }),
    } as unknown as CoreClient);
    render(<PeoplePlace />);
    act(() => showPlaces(["people"]));
    await later();
    act(() => choosePerson(ADA));
    await later();
    act(() => choosePerson(null));
    call.mockClear();
    await act(async () =>
      show({ locator: { entry_id: "e" }, parent: { id: "f" }, properties: [] }),
    );
    await later();
    expect(call).not.toHaveBeenCalled();
  });

  it("stands with why it knows nobody, and lists them once the drive can be read", async () => {
    held = { harbor: new Error("no") };
    render(<PeoplePlace />);
    await later();
    expect(place()?.face.empty).toBe("The people of harbor could not be read.");
    held.harbor = [ADA];
    await act(async () => {
      await place()
        ?.face.acts.find(({ id }) => id === "again")
        ?.run();
    });
    expect(place()?.face.rows).toHaveLength(1);
    expect(place()?.face.acts).toEqual([]);
  });

  it("is no place where this keeper has no drives at all", async () => {
    resetCoreClientForTest({
      call: async () => {
        throw { code: "unsupported", message: "no" };
      },
    } as unknown as CoreClient);
    render(<PeoplePlace />);
    await later();
    expect(place()).toBeUndefined();
  });

  it.each<[string, () => void]>([
    ["its control", () => fireEvent.click(screen.getByRole("button", { name: "Back to Work" }))],
    ["Alt and the arrow", () => fireEvent.keyDown(focused(), { key: "ArrowLeft", altKey: true })],
    ["the bracket", () => fireEvent.keyDown(focused(), { key: "[" })],
    ["the mouse", () => fireEvent.mouseUp(focused(), { button: 3 })],
  ])("leaves the person by the map's Back (%s), and the place by the next", async (_, back) => {
    const left = vi.fn();
    render(<River onBack={left} />);
    act(() => showPlaces(["people"]));
    await later();
    act(() => choosePerson(ADA));
    await later();
    back();
    expect(peopleStore.getState().chosen).toBeNull();
    expect(place()?.face.rows).toHaveLength(2);
    expect(left).not.toHaveBeenCalled();
    back();
    expect(left).toHaveBeenCalledTimes(1);
  });

  it.each<[string, () => void]>([
    ["its control", () => fireEvent.click(screen.getByRole("button", { name: "Back to Work" }))],
    ["Alt and the arrow", () => fireEvent.keyDown(focused(), { key: "ArrowLeft", altKey: true })],
    ["the mouse", () => fireEvent.mouseUp(focused(), { button: 3 })],
  ])("leaves the map's Back (%s) to the list of all places over the stone", async (_, back) => {
    const left = vi.fn();
    render(<River onBack={left} />);
    act(() => showPlaces(["people"]));
    await later();
    act(() => choosePerson(ADA));
    await later();
    document.querySelector("[data-place-stone]")?.setAttribute("inert", "");
    back();
    expect(left).toHaveBeenCalledTimes(1);
    expect(peopleStore.getState().chosen).toEqual(ADA);
  });

  it("leaves the map's Back alone while the person stands on no stone", async () => {
    const left = vi.fn();
    render(<River onBack={left} away />);
    act(() => showPlaces(["people"]));
    await later();
    act(() => choosePerson(ADA));
    await later();
    fireEvent.click(screen.getByRole("button", { name: "Back to Work" }));
    expect(left).toHaveBeenCalledTimes(1);
    expect(peopleStore.getState().chosen).toEqual(ADA);
  });

  it("shows the conversations of the projects their sessions bind, by the project's key alone", async () => {
    resetCompanionForTest(true);
    const elsewhere = { ...companionProject("harbor", "Other", "x"), key: "env-other/harbor" };
    threads.mockImplementation(({ shelf }) =>
      companionPage(
        shelf === "active"
          ? [
              companionThread("mine", { updatedAtMs: 2 }),
              companionThread("not", { project: elsewhere }),
              companionThread("ferry", { project: companionProject("ferry", "Ferry", "f") }),
            ]
          : [companionThread("settled", { state: "settled", updatedAtMs: 9 })],
      ),
    );
    vi.mocked(sessionsOf).mockResolvedValue([
      session("Plan"),
      // Not of this person's drive, whoever answered it.
      session("Far", { domain: "family", projects: ["env-fixture/ferry"] }),
    ]);
    render(<PeoplePlace />);
    act(() => showPlaces(["people"]));
    act(() => choosePerson(ADA));
    await later();
    const ids = place()?.face.rows.map(({ id }) => id) ?? [];
    expect(ids.filter((id) => id.startsWith("session:"))).toEqual(["session:harbor/s-Plan"]);
    expect(ids.filter((id) => id.startsWith("thread:"))).toEqual(["thread:settled", "thread:mine"]);
    const row = rowOf(place(), "thread:mine")?.target;
    if (row?.to === "elsewhere") row.run();
    expect(companionOpen).toHaveBeenCalledWith({ threadId: "mine" });

    act(() => resetCompanionForTest(false));
    expect(rowOf(place(), "conversations")).toBeUndefined();
  });

  it("says what could not be read, and writes nothing of it to the log", async () => {
    resetCompanionForTest(true);
    const secret = "!harbor:example.org of Ada";
    vi.mocked(peopleRooms).mockRejectedValue({ code: "syncUnavailable", message: secret });
    vi.mocked(sessionsOf).mockRejectedValue(new Error("Not in this version."));
    held.family = new Error(secret);
    render(<PeoplePlace />);
    act(() => showPlaces(["people"]));
    await later();
    expect(place()?.face.note).toBe("The people of family could not be read.");
    act(() => choosePerson(ADA));
    await later();
    expect(rowOf(place(), "handle:0")?.detail).toBe(ROOMS_UNREAD);
    expect(rowOf(place(), "sessions")?.detail).toBe("Not in this version.");
    expect(rowOf(place(), "conversations")?.detail).toMatch(/found through the sessions/);
    expect(vi.mocked(frontendErrorReport)).toHaveBeenCalled();
    expect(JSON.stringify(vi.mocked(frontendErrorReport).mock.calls)).not.toMatch(/Ada|!harbor/);
  });

  it("keeps who was listed when a drive cannot be read any more", async () => {
    render(<PeoplePlace />);
    act(() => showPlaces(["people"]));
    await later();
    act(() => choosePerson(ADA));
    held.harbor = new Error("no");
    act(() => ticks.get("harbor")?.());
    await later(CHANGED_WAIT_MS);
    expect(peopleStore.getState().chosen).toEqual(ADA);
    act(() => choosePerson(null));
    expect(place()?.face.rows).toHaveLength(2);
    expect(place()?.face.note).toBe("The people of harbor could not be read.");
  });

  it("reads only the first handles of a note that lists very many", async () => {
    const handles = Array.from({ length: HANDLES_MOST + 5 }, (_, n) => `h${n}@example.org`);
    held.harbor = [person("Many", handles)];
    render(<PeoplePlace />);
    act(() => showPlaces(["people"]));
    await later();
    act(() => choosePerson(peopleStore.getState().drives?.[0].people[0] ?? null));
    await later();
    expect(vi.mocked(peopleRooms).mock.lastCall?.[0]).toHaveLength(HANDLES_MOST);
    expect(place()?.face.note).toContain("Only the first 20 of 25 addresses are read.");
  });

  it("finds a person written down since, when somebody comes back to keeper", async () => {
    held = { harbor: [] };
    render(<PeoplePlace />);
    await later(LOOK_AGAIN_MS);
    expect(place()).toBeUndefined();
    held.harbor = [ADA];
    act(() => void window.dispatchEvent(new Event("focus")));
    await later();
    expect(place()?.reading.text).toBe("1 person");
  });

  it("takes its place away with the map", async () => {
    const { unmount } = render(<PeoplePlace />);
    await later();
    expect(place()).toBeDefined();
    unmount();
    expect(place()).toBeUndefined();
  });
});
