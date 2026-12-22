/**
 * Writing Cypher in the search bar (epic-journey-search): the field and the help under it. This is
 * the plain field the bar is built against; the editor with completion, templates and the builder
 * takes its place behind the same props.
 */
import type { CypherPanelProps } from "./contract";

export default function CypherPanel({
  query,
  onChange,
  onRun,
  running,
  problem,
  onLeave,
}: CypherPanelProps) {
  return (
    <div className="journey-cypher">
      <textarea
        className="journey-cypher-field"
        aria-label="Cypher query"
        rows={3}
        spellCheck={false}
        value={query}
        onChange={(event) => onChange(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) {
            event.preventDefault();
            onRun(query, null);
          } else if (event.key === "Escape") {
            event.preventDefault();
            event.stopPropagation();
            onLeave("bar");
          }
        }}
      />
      <button type="button" disabled={running} onClick={() => onRun(query, null)}>
        Run
      </button>
      {problem !== null && <p role="alert">{problem.message}</p>}
    </div>
  );
}
