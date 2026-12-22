/** Checking a query while it is written (E05-REQ-11): 300 ms after the last keystroke, latest only. */
import { useEffect, useRef, useState } from "react";
import type { GraphCypherProblemVm } from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import type { CypherPanelProps } from "./contract";

const logCheck = logFailure("cypher.check");

export const CHECK_AFTER_MS = 300;

/** What is wrong with `query`; `null` while nothing is known to be. `null` asks nothing. */
export function useCheck(
  query: string | null,
  check: CypherPanelProps["check"],
): GraphCypherProblemVm | null {
  const [answer, setAnswer] = useState<{ query: string; problem: GraphCypherProblemVm | null }>();
  const asking = useRef(check);
  asking.current = check;
  useEffect(() => {
    if (query === null || query.trim() === "") return;
    let live = true;
    const timer = setTimeout(() => {
      asking.current(query).then(
        (problem) => {
          if (live) setAnswer({ query, problem });
        },
        // The person is not told: running the query will say why it cannot be.
        logCheck,
      );
    }, CHECK_AFTER_MS);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [query]);
  return answer !== undefined && answer.query === query ? answer.problem : null;
}
