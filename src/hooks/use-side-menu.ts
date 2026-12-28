/**
 * The side menu in keeper's main window (all-in-river E04-REQ-04): whether it stands, the chord that shows and hides it, and where the
 * keyboard goes when it goes with the menu.
 */
import { type FocusEvent, useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { useStore } from "zustand";
import { readChord, underDialog } from "@/lib/chord";
import { drawnStore } from "@/lib/places/published";
import { riverGroundStore, useRiverState } from "@/lib/room/river-state";
import { hiddenMenuIsBack, tellOfHiddenMenu, toggleSideMenu } from "@/lib/side-menu";
import {
  LONG_WAIT_MS,
  MAP_COMES_MS,
  sideMenuShows,
  sideMenuStore,
  useSideMenu,
} from "@/lib/stores/side-menu";

/**
 * `inGround`: what the person is in stands over the map (`ground.tsx`), whose bars have `Places`. `here`: this window has room for a menu
 * at all; the phone's stack has a drawer in its place, and nothing of this is said there.
 */
export function useSideMenuShows(inGround: boolean, here: boolean): boolean {
  const setting = useSideMenu((s) => s.shown);
  const state = useRiverState();
  // The map leads somewhere once its bar stands, and a view that is drawn without its room has no bar at all.
  const bar = useStore(riverGroundStore, (s) => s.search !== null);
  const roomless = useStore(riverGroundStore, (s) => s.roomless);
  const over = inGround && !roomless;
  const river = state === "there" && over && !bar ? "not-yet" : state;
  const waits = here && river === "not-yet";
  const [notYetMs, setNotYetMs] = useState(0);
  useEffect(() => {
    if (!waits) return;
    const after = [LONG_WAIT_MS, MAP_COMES_MS].map((ms) => setTimeout(() => setNotYetMs(ms), ms));
    return () => {
      after.forEach(clearTimeout);
      setNotYetMs(0);
    };
  }, [waits]);
  const asked = { river, inGround: over, notYetMs };
  const stands = here && sideMenuShows({ ...asked, setting });
  const forced = here && sideMenuShows({ ...asked, setting: false });
  useEffect(() => {
    if (stands) hiddenMenuIsBack();
  }, [stands]);
  const long = waits && !stands && notYetMs >= LONG_WAIT_MS;
  useLayoutEffect(() => {
    sideMenuStore.setState({ stands, forced, long });
    return () => sideMenuStore.setState({ stands: false, forced: false, long: false });
  }, [stands, forced, long]);
  useFirstTime(here && river === "there" && !stands);
  return stands;
}

/** Whoever comes up without the menu is told once, as soon as the map has drawn and somebody can see it. */
function useFirstTime(hidden: boolean): void {
  const told = useSideMenu((s) => s.told);
  const drawn = useStore(drawnStore, (s) => s.drawn);
  const due = hidden && drawn && !told;
  useEffect(() => {
    if (!due) return;
    const tell = () => {
      if (document.visibilityState !== "hidden") tellOfHiddenMenu();
    };
    tell();
    document.addEventListener("visibilitychange", tell);
    return () => document.removeEventListener("visibilitychange", tell);
  }, [due]);
}

/**
 * Alt Shift B, on a Mac Command Shift B, wherever keeper has the keyboard: nobody writes a letter with it, so a field and a file's
 * editor have no say in it, but for an editor that took the key for itself.
 */
export function useSideMenuShortcut(here: boolean): void {
  useEffect(() => {
    if (!here) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.isComposing || event.defaultPrevented || !event.shiftKey) return;
      const { mod, option } = readChord(event);
      if (!mod || option || event.key.toLowerCase() !== "b" || underDialog()) return;
      event.preventDefault();
      if (!event.repeat) toggleSideMenu();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [here]);
}

/**
 * For the menu's own element: it hears where in it the focus is, also in a list of choices that it opened elsewhere in the page. When
 * the menu goes with the focus in it, that goes back to where it came from, a line that somebody writes among them, else to what stands
 * beside it. A dialog that stands meanwhile keeps its own.
 */
export function useFocusGoesBeside(): (event: FocusEvent) => void {
  const held = useRef<Element | null>(null);
  const before = useRef<HTMLElement | null>(null);
  useLayoutEffect(
    () => () => {
      // It is still in the page now, and out of it before the next task.
      if (held.current === null || held.current !== document.activeElement) return;
      const to = before.current;
      queueMicrotask(() => {
        if (to?.isConnected && to.closest("[inert]") === null) to.focus({ preventScroll: true });
        else riverGroundStore.getState().focus?.();
      });
    },
    [],
  );
  return useCallback((event: FocusEvent) => {
    const { target, relatedTarget: from, currentTarget: menu } = event;
    // From one row to the next, and into what the menu opened over the page, it is in the menu all the while.
    if (from instanceof HTMLElement && !menu.contains(from) && from !== held.current)
      before.current = from;
    held.current = target;
  }, []);
}
