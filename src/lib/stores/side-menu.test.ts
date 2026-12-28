import { afterEach, describe, expect, it } from "vitest";
import type { RiverState } from "@/lib/room/river-state";
import {
  MAP_COMES_MS,
  readSideMenuForTest,
  SIDE_MENU_COOKIE,
  showSideMenu,
  sideMenuShows,
  sideMenuStore,
  toldOfSideMenu,
} from "./side-menu";

const EARLY = 0;
const JUST_BEFORE = MAP_COMES_MS - 1;
const LATE = MAP_COMES_MS;

/** Every case there is without the setting: the map, whether what the person is in has `Places`, how long they wait; the menu stands. */
const WITHOUT: readonly [river: RiverState, inGround: boolean, notYetMs: number, shows: boolean][] =
  [
    // The one ordinary day: the map stands under what they are in.
    ["there", true, EARLY, false],
    ["there", true, LATE, false],
    // Keeperbook, a view nobody knows, one whose room failed: nothing else leads out.
    ["there", false, EARLY, true],
    ["there", false, LATE, true],
    // No map: it failed, the home hides it, this build has none.
    ["not-here", true, EARLY, true],
    ["not-here", true, LATE, true],
    ["not-here", false, EARLY, true],
    ["not-here", false, LATE, true],
    // One that is to come: nothing flashes, and nobody waits for ever.
    ["not-yet", true, EARLY, false],
    ["not-yet", true, JUST_BEFORE, false],
    ["not-yet", true, LATE, true],
    ["not-yet", false, EARLY, false],
    ["not-yet", false, JUST_BEFORE, false],
    ["not-yet", false, LATE, true],
  ];

afterEach(() => {
  // biome-ignore lint/suspicious/noDocumentCookie: clearing cookie state is this test's subject
  document.cookie = `${SIDE_MENU_COOKIE}=; path=/; max-age=0`;
  readSideMenuForTest();
});

describe("whether the side menu stands", () => {
  // The slowest start that was measured, 3.2 s, and room for a slower machine; nobody waits longer than that locked in.
  it("waits five seconds for a map that is to come", () => {
    expect(MAP_COMES_MS).toBe(5_000);
  });

  it.each(WITHOUT)("hidden by choice: map %s, in the ground %s, after %i ms → %s", (...one) => {
    const [river, inGround, notYetMs, shows] = one;
    expect(sideMenuShows({ setting: false, river, inGround, notYetMs })).toBe(shows);
  });

  it.each(WITHOUT)("asked for, it stands at once: map %s, in the ground %s, %i ms", (...one) => {
    const [river, inGround, notYetMs] = one;
    expect(sideMenuShows({ setting: true, river, inGround, notYetMs })).toBe(true);
  });
});

describe("the choice", () => {
  it("is to hide it where nobody chose, and what was chosen is there as the next window comes up", () => {
    readSideMenuForTest();
    expect(sideMenuStore.getState().shown).toBe(false);
    showSideMenu(true);
    sideMenuStore.setState({ shown: false });
    readSideMenuForTest();
    expect(sideMenuStore.getState().shown).toBe(true);
    showSideMenu(false);
    readSideMenuForTest();
    expect(sideMenuStore.getState().shown).toBe(false);
  });

  it("counts whoever made it as told of the menu, and being told as no choice", () => {
    expect(sideMenuStore.getState().told).toBe(false);
    toldOfSideMenu();
    readSideMenuForTest();
    expect(sideMenuStore.getState()).toMatchObject({ shown: false, told: true });
    showSideMenu(true);
    readSideMenuForTest();
    expect(sideMenuStore.getState()).toMatchObject({ shown: true, told: true });
  });

  it("is hidden where the jar holds what no build wrote", () => {
    // biome-ignore lint/suspicious/noDocumentCookie: arranging cookie state is this test's subject
    document.cookie = `${SIDE_MENU_COOKIE}=%; path=/`;
    readSideMenuForTest();
    expect(sideMenuStore.getState().shown).toBe(false);
  });
});
