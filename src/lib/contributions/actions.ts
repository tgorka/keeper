/**
 * Contributed actions → their handlers (story 124.1, FR-E124-4).
 *
 * A module's manifest may contribute actions in the palette registry's own
 * shape; the shell merges the present ones into the palette, the cheat sheet
 * and the native menu, and every one of those dispatches by id through
 * `dispatchPaletteAction`, which consults this table after keeper's own
 * `paletteActionHandlers`. Add a contributed action's handler here and
 * nowhere else.
 *
 * The `app` and `graph` navigation actions (`open-river`, `open-home`,
 * `open-agents`, `open-sync`, `open-files`, `open-notes`, `open-keeperbook`,
 * `open-graph`, `open-settings`) are wired beside keeper's own view switches
 * in `paletteActionHandlers` (and verified against `ACTION_VIEW` by
 * `hidden-features.test.ts`). This map stays empty at import as the extension
 * table for future non-view module actions. An id bound nowhere is reported
 * and does nothing, as an unknown palette id always has.
 */
import type { RoomSelection } from "@/lib/stores/rooms";

/** A contributed action's handler, given the open chat when there is one. */
export type ContributedActionHandler = (context: RoomSelection | null) => void | Promise<void>;

/** Contributed action id → its handler. Nothing registers here at import. */
export const contributedActionHandlers: Record<string, ContributedActionHandler> = {};
