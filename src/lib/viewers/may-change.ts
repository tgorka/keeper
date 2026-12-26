/**
 * Whether the map and what is opened from it may change anything (D-116). The shell says so once
 * (`JourneyShell.changes`); whoever offers a change asks here and nowhere else.
 *
 * On a phone and a tablet the graph module binds its reads alone (`GraphMap`), so a change offered there
 * would only be refused. A page of Keeperbook opened from
 * such a map is shown alone (`page-viewer.tsx`), and written in Keeperbook.
 */
import { createContext, useContext } from "react";

export const MayChange = createContext(true);

export const useMayChange = (): boolean => useContext(MayChange);
