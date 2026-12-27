/**
 * What a stone shows while it is filtered beside the words themselves (journey E02-REQ-27 … E02-REQ-29): the chips, the
 * shared tag autocomplete (`TagInput`, also loaded when the sky search bar unfolds), and under the list what an agent draws
 * there. The press on the magnifier or unfolding the search bar loads it (`FACE_FILTER` in `pressed.ts`); the stone's field
 * is the stone's own, there with the press, since whoever pressed it writes at once.
 */
import type { NodeRefResolver } from "@/components/a2ui/node-ref-context";
import { JOURNEY_FINDER_AGENT_SLOT } from "@/lib/stores/a2ui-slots";
import { AgentSlot } from "./agent-slot";

export { Filters } from "./filters";
export { TagInput } from "./tag-input";

/** Where an agent draws under what was found. */
export function FaceAgents({ resolver }: { resolver: NodeRefResolver }) {
  return (
    <div className="journey-agent-slot" data-slot={JOURNEY_FINDER_AGENT_SLOT}>
      <AgentSlot slot={JOURNEY_FINDER_AGENT_SLOT} resolver={resolver} />
    </div>
  );
}
