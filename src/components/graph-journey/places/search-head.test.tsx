/**
 * The head of the search stone (E05-REQ-16, E06-REQ-30, E06-REQ-31): how many were found stands with
 * what is done with the answer, and what the list shows stands over the list. jsdom lays nothing out,
 * so this holds what stands on which line and the order the keys reach it in.
 */
import { render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import type { SearchHit } from "../atlas";
import { NO_QUESTION, type SearchQuestion } from "../search-question";
import { SearchStone } from "../search-stone";
import type { SearchAnswer } from "../use-search";
import { type FreshHits, FreshSwitch } from "./fresh-hits";
import { KeepSearch } from "./keep-search";

const HQ = "https://hq.example";
const nothing = () => {};

function stand(
  asked: Partial<SearchQuestion> = {},
  fresh = 3,
  more: Partial<SearchAnswer> = {},
  reveal: string | null = null,
  onRevealed = nothing,
) {
  const question: SearchQuestion = { ...NO_QUESTION, text: "harbor", ...asked };
  const answer: SearchAnswer = {
    question,
    status: "ready",
    hits: [] as readonly SearchHit[],
    about: [],
    count: 24,
    drives: ["tgdrive"],
    table: null,
    index: null,
    beyond: false,
    cut: null,
    apart: [],
    notes: [],
    problem: null,
    error: null,
    partial: null,
    slow: [],
    away: [],
    nowhere: false,
    gone: null,
    more: false,
    rest: false,
    ...more,
  };
  const news: FreshHits = {
    shown: answer,
    links: new Set(),
    count: fresh,
    only: false,
    setOnly: nothing,
  };
  render(
    <ul>
      <SearchStone
        answer={answer}
        waiting={false}
        order="best"
        onOrder={nothing}
        drives={[{ domain: "tgdrive", server: HQ }]}
        several
        bounds={{ left: 0, top: 0, width: 400, height: 400 }}
        measure={nothing}
        cutout="outcrop-water"
        mixed
        selected={null}
        windowsOpen={false}
        canOpen={() => false}
        onPick={nothing}
        onOpen={nothing}
        onMenu={nothing}
        onMore={nothing}
        onRetry={nothing}
        onLeaveTop={nothing}
        reveal={reveal}
        onRevealed={onRevealed}
        onAsk={nothing}
        onButtonMenu={nothing}
        menuOpen={null}
        keep={
          <KeepSearch
            question={question}
            kept={{ id: "s1", name: "harbor", question, savedAtMs: 1, known: [] }}
            pinned
            onKeep={nothing}
            onForget={nothing}
            onPin={nothing}
          />
        }
        news={fresh > 0 && <FreshSwitch fresh={news} all={24} />}
      />
    </ul>,
  );
  const [count, head] = [".journey-face-topbar", ".journey-found-head"].map(
    (line) => document.querySelector<HTMLElement>(line) as HTMLElement,
  );
  return { count, head };
}

describe("the head of the search stone", () => {
  it("leaves the count its line, with what is done with the answer alone beside it", () => {
    const { count } = stand();
    expect(count).toHaveTextContent(/^Found\s*·\s*24 in tgdrive/);
    const beside = within(count).getAllByRole("button");
    expect(beside.map((button) => button.textContent)).toEqual(["Pinned", "Forget"]);
    expect(within(count).queryByRole("radiogroup")).toBeNull();
    expect(within(count).queryByRole("combobox")).toBeNull();
  });

  it("puts what the list shows over the list, reached in the order it is read", () => {
    const { head } = stand({ kind: "Resource" });
    const read = [...head.children].map(
      (part) =>
        part.getAttribute("aria-label") ?? part.querySelector("select")?.ariaLabel ?? part.tagName,
    );
    expect(read).toEqual(["H3", "Narrowed to", "Show", "Order the results"]);
    expect(within(head).getByRole("radio", { name: "New 3" })).toBeInTheDocument();
  });

  it("offers no order of a query's rows, and no New when nothing is", () => {
    const { count, head } = stand({ how: "cypher", text: "MATCH (n) RETURN n.title" }, 0);
    expect(count).toHaveTextContent(/^Answer\s*·\s*24 rows/);
    expect(screen.queryByRole("combobox")).toBeNull();
    expect(head.children).toHaveLength(1);
  });
});

describe("an answer while a drive is still searched (E05-REQ-23)", () => {
  const hit: SearchHit = {
    id: "file e1",
    drive: { domain: "tgdrive", server: HQ },
    placed: null,
    file: { entry: "e1", folder: "", link: "keeper://d/tgdrive/file/e1" } as SearchHit["file"],
    score: 1,
    reasons: ["words"],
    title: [{ text: "Harbor", hit: false }],
    passage: [],
  };

  it("waits for the row to go back to, and gives up on it once all is there", () => {
    const onRevealed = vi.fn();
    const slow = { hits: [hit], count: 1, slow: ["neuradrive"] };
    stand({}, 0, slow, "file elsewhere", onRevealed);
    expect(onRevealed).not.toHaveBeenCalled();
    stand({}, 0, { ...slow, slow: [] }, "file elsewhere", onRevealed);
    expect(onRevealed).toHaveBeenCalledTimes(1);
  });

  it("does not say that there is nothing", () => {
    stand({}, 0, { count: 0, drives: [], slow: ["neuradrive"] });
    expect(screen.getByText("nothing yet")).toBeInTheDocument();
    expect(screen.queryByText("Nothing says or means this.")).toBeNull();
    expect(screen.getByRole("region", { name: "“harbor”" })).toHaveAttribute("aria-busy", "true");
  });
});
