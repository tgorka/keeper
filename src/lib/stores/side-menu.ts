/**
 * Whether the side menu stands beside what the person is in (all-in-river E04-REQ-04). It is hidden until somebody asks for it: `Places`,
 * Options, the line and the search hold what it held. The choice is this device's, in a cookie that is read as this module loads, so that
 * the first drawing knows it: neither the menu nor its absence flashes. How the menu is folded is another choice, and stays as it was
 * for whoever shows it (`sidebar-fold.ts`).
 *
 * **Nobody is locked in.** {@link sideMenuShows} is the one rule, and the choice is not all of it: where nothing else leads out, the menu
 * stands whatever was chosen.
 */
import { useStore } from "zustand";
import { createStore } from "zustand/vanilla";
import { readCookies } from "@/components/ui/cookie-writer";
import type { RiverState } from "@/lib/room/river-state";
import { foldFlagsCookie, persistFold, readFoldFlags } from "@/lib/stores/fold-cookie";

/**
 * Whoever waits for the map longer than this is given the menu: until then nothing is drawn that may go again. On a laptop in daily use
 * 56 windows needed mostly about a second from their process to the first reading of the river, 24 of them over a second after they were
 * connected; 2.5 to 3 s after an installation, and 3.2 s once. None of them came up after the computer was switched on.
 */
export const MAP_COMES_MS = 5_000;
/** After this the window says which keys show the menu meanwhile. */
export const LONG_WAIT_MS = 2_000;

export interface SideMenuAsked {
  /** `Show side menu`, as the person chose it. */
  setting: boolean;
  /** `there` once the map has drawn: only then does its bar lead anywhere. */
  river: RiverState;
  /** What the person is in stands over the map, or has `Places` in a bar of its own. */
  inGround: boolean;
  /** For how long the map has been `not-yet`. */
  notYetMs: number;
}

/** The one rule. Every case of it is in `side-menu.test.ts`. */
export function sideMenuShows({ setting, river, inGround, notYetMs }: SideMenuAsked): boolean {
  if (setting) return true;
  if (river === "not-yet") return notYetMs >= MAP_COMES_MS;
  return river === "not-here" || !inGround;
}

export const SIDE_MENU_COOKIE = "keeper_side_menu";
/** `told`: this device was told once that the menu is hidden and how it comes back, or somebody here has moved it by themselves. */
const KEPT = ["shown", "told"] as const;
type Kept = Record<(typeof KEPT)[number], boolean>;
const FRESH: Kept = { shown: false, told: false };

const readKept = (): Kept => readFoldFlags(readCookies(), SIDE_MENU_COOKIE, KEPT, FRESH);

export interface SideMenuState extends Kept {
  /** It stands beside the window's content now, by whatever case of the rule: the shell says so. */
  stands: boolean;
  /** It would stand also if nobody had asked for it. */
  forced: boolean;
  /** The map is long in coming, and the menu does not stand yet. */
  long: boolean;
  /** What the last press on its chord or its entry in Options came to, for whoever hears the screen. */
  said: string;
}

export const sideMenuStore = createStore<SideMenuState>()(() => ({
  ...readKept(),
  stands: false,
  forced: false,
  long: false,
  said: "",
}));

export const useSideMenu = <T>(select: (state: SideMenuState) => T): T =>
  useStore(sideMenuStore, select);

/** The person chose it; `said` where what they pressed does not say so itself. */
export function showSideMenu(shown: boolean, said = ""): void {
  sideMenuStore.setState({ shown, said });
  toldOfSideMenu();
}

/** Writes the choice too: it is one cookie. */
export function toldOfSideMenu(): void {
  sideMenuStore.setState({ told: true });
  const { shown } = sideMenuStore.getState();
  persistFold(foldFlagsCookie(SIDE_MENU_COOKIE, KEPT, { shown, told: true }));
}

/** Test-only: as a window that has just come up reads it. */
export const readSideMenuForTest = (): void =>
  sideMenuStore.setState({ ...readKept(), stands: false, forced: false, long: false, said: "" });
