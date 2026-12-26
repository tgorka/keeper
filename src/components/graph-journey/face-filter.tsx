/**
 * What a stone shows while it is filtered (journey E02-REQ-27 … E02-REQ-29): the words and where they are looked for, the
 * chips, and under the list what an agent draws there. The press on the magnifier loads it (`FACE_FILTER` in `pressed.ts`).
 */
import { X } from "lucide-react";
import type { NodeRefResolver } from "@/components/a2ui/node-ref-context";
import { JOURNEY_FINDER_AGENT_SLOT } from "@/lib/stores/a2ui-slots";
import { AgentSlot } from "./agent-slot";
import { ALL_DRIVES, type Atlas } from "./atlas";
import { Filters } from "./filters";
import { MAX_TEXT } from "./find-rules";
import type { Finder, SearchScope } from "./use-finder";

const SCOPES: SearchScope[] = ["collection", "subtree", "drive"];

export interface FaceFilterProps {
  atlas: Atlas | null;
  /** The stone's title. */
  title: string;
  finder: Finder;
  onClear(): void;
}

export function FaceFilter({ atlas, title, finder, onClear }: FaceFilterProps) {
  const scopeLabel =
    finder.scope === "drive"
      ? atlas?.several
        ? ALL_DRIVES
        : (atlas?.drives[0]?.domain ?? "drive")
      : finder.scope === "subtree"
        ? `Under ${title}`
        : `In ${title}`;
  return (
    <div className="journey-face-filter" data-testid="journey-map-filter">
      <div className="journey-face-query">
        <button
          type="button"
          className="journey-face-scope"
          title="Change filter scope (current stone / subfolders / drive)"
          onClick={() =>
            finder.setScope(SCOPES[(SCOPES.indexOf(finder.scope) + 1) % SCOPES.length])
          }
        >
          {scopeLabel}
        </button>
        <input
          type="text"
          data-filter-field=""
          aria-label={`Filter ${title}`}
          placeholder={`Filter ${title}`}
          maxLength={MAX_TEXT}
          spellCheck={false}
          value={finder.text}
          onChange={(event) => finder.setText(event.target.value)}
        />
        <button type="button" aria-label="Clear filter" onClick={onClear}>
          <X className="size-3.5" aria-hidden />
        </button>
      </div>
      <Filters finder={finder} />
      {finder.notice !== null && (
        <p className="journey-face-notice" role="status">
          {finder.notice}
        </p>
      )}
    </div>
  );
}

/** Where an agent draws under what was found. */
export function FaceAgents({ resolver }: { resolver: NodeRefResolver }) {
  return (
    <div className="journey-agent-slot" data-slot={JOURNEY_FINDER_AGENT_SLOT}>
      <AgentSlot slot={JOURNEY_FINDER_AGENT_SLOT} resolver={resolver} />
    </div>
  );
}
