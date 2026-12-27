import { useSyncExternalStore } from "react";
import { useShellLayout } from "./use-shell-layout";

/** The map's own wide layout begins here (`writing-layout.ts`); below it the flags stand where the corner is. */
const WIDE = "(min-width: 940px)";
/** The least short side of a screen that holds that layout: its 600 px, and the system's bars of 24 and, a taskbar, 60. */
const SHORT_SIDE = 684;

const list = () => window.matchMedia?.(WIDE);
const subscribe = (changed: () => void) => {
  const query = list();
  query?.addEventListener("change", changed);
  return () => query?.removeEventListener("change", changed);
};

/**
 * Whether the river map has the whole screen of a tablet held sideways, with no bar of the shell's over it. The
 * height is the screen's and not the window's: a keyboard on the screen takes from the window and must not bring the
 * bar back.
 */
export function useWideMap(): boolean {
  const { split } = useShellLayout();
  const wide = useSyncExternalStore(subscribe, () => list()?.matches === true);
  return split && wide && Math.min(window.screen.width, window.screen.height) >= SHORT_SIDE;
}
