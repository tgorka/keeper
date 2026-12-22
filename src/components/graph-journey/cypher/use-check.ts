/** Checking a query while it is written (E05-REQ-11): 300 ms after the last keystroke, latest only. */
import { useEffect, useState } from "react";
import { logFailure } from "@/lib/failure";
import type { CypherMistake } from "../atlas";
import type { CypherPanelProps } from "./contract";

const logCheck = logFailure("cypher.check");

export const CHECK_AFTER_MS = 300;

/**
 * What is wrong with `query`; `null` while nothing is known to be. `null` asks nothing. Another
 * `check` asks it of another place, so what the last one said does not hold.
 */
export function useCheck(
  query: string | null,
  check: CypherPanelProps["check"],
): CypherMistake | null {
  const [answer, setAnswer] = useState<{
    query: string;
    check: CypherPanelProps["check"];
    problem: CypherMistake | null;
  }>();
  useEffect(() => {
    if (query === null || query.trim() === "") return;
    let live = true;
    const timer = setTimeout(() => {
      check(query).then(
        (problem) => {
          if (live) setAnswer({ query, check, problem });
        },
        // The person is not told: running the query will say why it cannot be.
        logCheck,
      );
    }, CHECK_AFTER_MS);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, [query, check]);
  return answer?.query === query && answer.check === check ? answer.problem : null;
}
