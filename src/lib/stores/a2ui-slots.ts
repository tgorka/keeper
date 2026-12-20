/**
 * The agent slots keeper's own views host (RJ/AD-7): an a2ui surface whose definition asks for one
 * of them is drawn there, inside keeper's chrome, and never opened in the Panel Strip.
 *
 * The ids are the graph module's `SlotDecl`s (`keeper_graph_api::JOURNEY_*_AGENT_SLOT`), which the
 * registry snapshot lists; `src/test/contribution-bindings.test.ts` holds the two lists equal. This
 * module imports nothing, so the opener in keeper's first chunk can read it without pulling the
 * journey's lazy chunk in (`check:journey-chunks`).
 */

/** Below the journey's search results, in the right panel. */
export const JOURNEY_FINDER_AGENT_SLOT = "graph/journey-finder-agent/v1";

/** At the foot of the journey's inspector, for the selected node. */
export const JOURNEY_INSPECTOR_AGENT_SLOT = "graph/journey-inspector-agent/v1";

/** Every slot a keeper view hosts: a surface asking for one of them opens no panel. */
export const A2UI_HOSTED_SLOTS: readonly string[] = [
  JOURNEY_FINDER_AGENT_SLOT,
  JOURNEY_INSPECTOR_AGENT_SLOT,
];

/** Whether a view of keeper's hosts `slot`. */
export function isHostedSlot(slot: string | null): boolean {
  return slot !== null && A2UI_HOSTED_SLOTS.includes(slot);
}
