/** What the unfolded search bar shows before a word is typed. It comes with the bar's chips, by the press that unfolds it. */
import { Fragment, useId } from "react";
import type { DomainVm } from "@/lib/core/gen/operations";
import { cn } from "@/lib/utils";
import { namedFilters } from "./named-filters";
import type { SearchQuestion } from "./search-question";
import type { Question, SearchState } from "./use-search";

const plural = (count: number, one: string, many: string) =>
  `${count.toLocaleString("en")} ${count === 1 ? one : many}`;

/** Before a word is typed: what was asked lately, and four sentences that ask the graph. */
export function Before({
  recent,
  drives,
  questions,
  onPick,
  onAsk,
}: {
  recent: SearchState["recent"];
  drives: readonly DomainVm[];
  questions: readonly Question[] | null;
  onPick(question: SearchQuestion): void;
  onAsk(question: Question): void;
}) {
  const [recentId, askId] = [useId(), useId()];
  return (
    <div className="journey-search-columns">
      <section aria-labelledby={recentId}>
        <h3 id={recentId}>Recent</h3>
        {recent.length === 0 ? (
          <p className="journey-search-quiet">What you find is kept here, on this device.</p>
        ) : (
          <ul>
            {recent.map(({ question, found }) => {
              const query = question.how === "cypher";
              const said = question.sentence ?? question.text.replace(/\s+/g, " ");
              // Two that say the same are told apart by where and for what they were asked.
              const narrowed = namedFilters(question, drives).map(({ label }) => label);
              return (
                <li key={JSON.stringify(question)}>
                  <button
                    type="button"
                    className="journey-search-item"
                    title={[said, ...narrowed].join(" · ")}
                    onClick={() => onPick(question)}
                  >
                    <span
                      className={cn(
                        "journey-search-said",
                        query && !question.sentence && "journey-search-code",
                      )}
                    >
                      {said}
                    </span>
                    {narrowed.length > 0 && (
                      <span className="journey-search-limits">{narrowed.join(", ")}</span>
                    )}
                    <small>
                      {query ? plural(found, "row", "rows") : `${found.toLocaleString("en")} found`}
                    </small>
                  </button>
                </li>
              );
            })}
          </ul>
        )}
      </section>
      {questions?.length !== 0 && (
        <section aria-labelledby={askId}>
          <h3 id={askId}>Ask the graph</h3>
          {questions === null ? (
            <p className="journey-search-quiet">Reading the names in your drives…</p>
          ) : (
            <ul>
              {questions.map((question) => (
                <li key={question.id}>
                  <button
                    type="button"
                    className="journey-search-item"
                    onClick={() => onAsk(question)}
                  >
                    <span className="journey-search-said">
                      {question.parts.map(({ text, blank }) =>
                        blank ? <em key={text}>{text}</em> : <Fragment key={text}>{text}</Fragment>,
                      )}
                    </span>
                  </button>
                </li>
              ))}
            </ul>
          )}
        </section>
      )}
    </div>
  );
}
