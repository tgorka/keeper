/** What a reading about one person asks, and when it stops (Companion E05 S6). */
import { afterEach, beforeEach, expect, it, vi } from "vitest";

vi.mock("@/lib/people/sessions", () => ({ sessionsOf: vi.fn() }));
vi.mock("@/lib/ipc/messenger/people", () => ({ peopleRooms: vi.fn(async () => []) }));

import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import { companionStore, resetCompanionForTest } from "@/lib/stores/companion";
import { companionPage, companionProject } from "../../../dev/companion-fixture";
import type { Person } from "./contract";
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

it("asks nothing for a place nobody sees", async () => {
  showPeople(false);
  vi.mocked(sessionsOf).mockClear();
  await readAbout(ADA);
  expect(sessionsOf).not.toHaveBeenCalled();
});
