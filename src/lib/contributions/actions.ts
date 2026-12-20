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
 * Empty today: no module in this program contributes an action, and
 * keeper's own 42 stay in `keeper_core::palette` (DW-E124-1). An id bound
 * nowhere is reported and does nothing, as an unknown palette id always has.
 */
import type { RoomSelection } from "@/lib/stores/rooms";

/** A contributed action's handler, given the open chat when there is one. */
export type ContributedActionHandler = (context: RoomSelection | null) => void | Promise<void>;

/** Contributed action id → its handler. Nothing registers here at import. */
export const contributedActionHandlers: Record<string, ContributedActionHandler> = {};
