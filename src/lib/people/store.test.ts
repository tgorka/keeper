/** What a reading about one person asks, and when it stops (Companion E05 S6). */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("@/lib/people/sessions", () => ({ sessionsOf: vi.fn() }));
vi.mock("@/lib/ipc/messenger/people", () => ({ peopleRooms: vi.fn(async () => []) }));

import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import type { AccountVm } from "@/lib/ipc/client";
import { peopleRooms } from "@/lib/ipc/messenger/people";
import { accountsStore } from "@/lib/stores/accounts";
import { companionStore, resetCompanionForTest } from "@/lib/stores/companion";
import { companionPage, companionProject } from "../../../dev/companion-fixture";
import type { HandleRooms, Person } from "./contract";
import { sessionsOf } from "./sessions";
import { choosePerson, peopleStore, readAbout, resetPeopleForTest, showPeople } from "./store";

const ADA: Person = { domain: "harbor", node: "n1", name: "Ada", handles: [] };
const settle = async () => {
  for (let n = 0; n < 20; n += 1) await Promise.resolve();
};

/** The pages of the companion's shelves that were asked for, each answered by hand. */
let pages: (() => void)[];

beforeEach(() => {
  pages = [];
  resetPeopleForTest();
  resetCompanionForTest(true);
  resetCoreClientForTest({
    call: async (operation: string) => {
      if (operation === "app.domains") return { domains: [{ server: "s", domain: "harbor" }] };
      if (operation !== "companion.threads") return { locator: null, properties: [] };
      return await new Promise((resolve) => {
        pages.push(() => resolve(companionPage([], { nextCursor: "more" })));
      });
    },
  } as unknown as CoreClient);
  vi.mocked(sessionsOf).mockResolvedValue([
    {
      domain: "harbor",
      node: "s1",
      title: "Plan",
      active: true,
      rooms: [],
      people: [],
      projects: [companionProject("harbor", "", "").key],
    },
  ]);
  showPeople(true);
  choosePerson(ADA);
});
afterEach(() => {
  resetPeopleForTest();
  resetCompanionForTest();
  resetCoreClientForTest();
});

it("goes on page after page while it is wanted", async () => {
  void readAbout(ADA);
  await settle();
  expect(pages).toHaveLength(1);
  pages[0]();
  await settle();
  expect(pages).toHaveLength(2);
});

it.each<[string, () => void]>([
  ["another person is chosen", () => choosePerson({ ...ADA, node: "n2" })],
  ["the place is not seen any more", () => showPeople(false)],
  ["the companion is switched off", () => companionStore.setState({ on: false })],
])("asks for no further page once %s", async (_, change) => {
  void readAbout(ADA);
  await settle();
  change();
  pages[0]();
  await settle();
  expect(pages).toHaveLength(1);
  expect(peopleStore.getState().about.conversations?.value ?? null).toBeNull();
});

describe("an account that signed out", () => {
  const account = (accountId: string) => ({ accountId }) as AccountVm;
  const room = (accountId: string, name: string) => ({
    accountId,
    roomId: `!${name}:h`,
    name,
    network: null,
    direct: false,
  });
  const read = (rooms: ReturnType<typeof room>[]): HandleRooms => ({
    handle: "@ada:h",
    kind: "matrix",
    address: "@ada:h",
    rooms,
    unread: 0,
    unproven: 0,
  });
  const both = [read([room("a", "secret"), room("b", "open")])];
  const known = () => JSON.stringify(peopleStore.getState());

  beforeEach(() => accountsStore.getState().hydrateAll([account("a"), account("b")]));
  afterEach(() => accountsStore.getState().clear());

  it("leaves none of its rooms behind, also where nobody looks", async () => {
    vi.mocked(peopleRooms).mockResolvedValue(both);
    void readAbout(ADA);
    await settle();
    showPeople(false);
    expect(known()).toContain("secret");
    accountsStore.getState().removeAccount("a");
    expect(known()).not.toContain("secret");
    expect(known()).toContain("open");
  });

  it("brings none back with an answer that was on its way", async () => {
    let answer: (rooms: HandleRooms[]) => void = () => {};
    vi.mocked(peopleRooms).mockReturnValue(
      new Promise((resolve) => {
        answer = resolve;
      }),
    );
    void readAbout(ADA);
    await settle();
    accountsStore.getState().removeAccount("a");
    answer(both);
    await settle();
    expect(known()).not.toContain("secret");
  });
});

it("asks nothing for a place nobody sees", async () => {
  showPeople(false);
  vi.mocked(sessionsOf).mockClear();
  await readAbout(ADA);
  expect(sessionsOf).not.toHaveBeenCalled();
});
