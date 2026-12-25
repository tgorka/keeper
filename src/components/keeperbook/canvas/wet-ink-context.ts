import { createContext } from "react";
import type { NativeWetInk, WetInkRect } from "@/lib/keeperbook/wet-ink";

/** The native layer that draws the wet stroke, where there is one (KB/AD-16). */
export const WetInkContext = createContext<NativeWetInk | null>(null);

const NOTHING: readonly WetInkRect[] = [];

/** Bars and menus over the page, in CSS pixels of the window: the native layer leaves them out. */
export const WetInkHolesContext = createContext<readonly WetInkRect[]>(NOTHING);
