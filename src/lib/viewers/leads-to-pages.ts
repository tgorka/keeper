/**
 * Where a page of Keeperbook pressed on the river map is opened: `null` where the map shows it itself. On a tablet the
 * map only reads (D-116), and one press leads to Keeperbook's own view over it, to be written in. The shell provides
 * it, the page's viewer asks (`page-viewer.tsx`).
 */
import { createContext, useContext } from "react";
import type { PagePlace } from "@/lib/stores/keeperbook";

export type LeadToPage = (page: PagePlace) => void;

export const LeadsToPages = createContext<LeadToPage | null>(null);

export const useLeadToPage = (): LeadToPage | null => useContext(LeadsToPages);
