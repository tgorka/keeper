/**
 * What a stone shows while it is filtered beside the words themselves (journey E02-REQ-27 … E02-REQ-29): the chips, and under the list what an agent draws
 * there. With them come the chips of the unfolded search bar.
 * The press on the magnifier or on the search bar loads it (`FACE_FILTER` in `pressed.ts`); the stone's field
 * is the stone's own, there with the press, since whoever pressed it writes at once.
 */
import { type ReactNode, useCallback } from "react";
import type { NodeRefResolver } from "@/components/a2ui/node-ref-context";
import type { DomainVm } from "@/lib/core/gen/operations";
import { JOURNEY_FINDER_AGENT_SLOT } from "@/lib/stores/a2ui-slots";
import { AgentSlot } from "./agent-slot";
import type { Atlas, TagOption } from "./atlas";
import { Before } from "./search-before";
import type { SearchQuestion } from "./search-question";
import { SearchWhere } from "./search-where";
import type { SearchState, useCypherHelp } from "./use-search";

export { Filters } from "./filters";
export { limits } from "./named-filters";
export { Before, SearchWhere };

const NO_HIDDEN: readonly string[] = [];

export interface SearchSheetProps {
  search: SearchState;
  drives: readonly DomainVm[];
  current: { id: string; title: string } | null;
  atlas?: Atlas | null;
  hidden?: readonly string[];
  help: ReturnType<typeof useCypherHelp>;
  empty: boolean;
  unfolded: boolean;
  onNotice(sentence: string | null): void;
  onFilterChange(part: Partial<SearchQuestion>): void;
  onPick(question: SearchQuestion): void;
  onAsk(query: string, sentence: string): void;
  children?: ReactNode;
}

/** The unfolded bar's filter chips and before-typing suggestions, kept inside `FACE_FILTER`. */
export function SearchSheet({
  search,
  drives,
  current,
  atlas,
  hidden,
  help,
  empty,
  unfolded,
  onNotice,
  onFilterChange,
  onPick,
  onAsk,
  children,
}: SearchSheetProps) {
  const { question, recent } = search;
  const cypher = question.how === "cypher";
  const loadSearchTags = useCallback(async (): Promise<readonly TagOption[]> => {
    if (atlas != null) return atlas.tags(hidden ?? NO_HIDDEN, question.drives);
    return help.vocabulary?.tags.map(({ text, count }) => ({ text, count })) ?? [];
  }, [atlas, hidden, question.drives, help.vocabulary]);

  return (
    <>
      <SearchWhere
        question={question}
        drives={drives}
        current={current}
        onNotice={onNotice}
        onChange={onFilterChange}
        propertiesCalled={help.propertiesCalled}
        active={unfolded}
        loadTags={
          (atlas != null ? atlas.queries : help.vocabulary != null) ? loadSearchTags : undefined
        }
      />
      {children}
      {empty && !cypher && (
        <Before
          recent={recent}
          drives={drives}
          questions={help.queries ? help.questions : []}
          onPick={onPick}
          onAsk={({ query, parts }) => onAsk(query, parts.map((part) => part.text).join(""))}
        />
      )}
    </>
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
