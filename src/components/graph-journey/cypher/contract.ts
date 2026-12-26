/**
 * What the search bar and its Cypher panel give each other (epic-journey-search, JS/AD-7). The bar
 * owns the query's text, runs it and shows its answer on the search stone; the panel helps the
 * person write it and owns nothing the bar needs.
 */
import type { GraphVocabularyOutput } from "@/lib/core/gen/operations";
import type { CypherMistake } from "../atlas";

/** What is said of a query where none is answered (`JourneyShell.queries`), whoever asks it. */
export const NOT_ASKED_HERE = "A Cypher query does not work on this device.";

/** The names of every drive the bar searches, one list. */
export type CypherVocabulary = Pick<
  GraphVocabularyOutput,
  "kinds" | "relations" | "joins" | "properties" | "tags" | "functions"
>;

/** A name in the drives, offered where a query names a thing by its title. */
export interface CypherTitle {
  title: string;
  /** Where it is, in words. */
  where: string;
  collection: boolean;
}

export interface CypherPanelProps {
  query: string;
  /** `whole`: what the person had written by hand gave its place to this, all of it. */
  onChange(query: string, whole?: boolean): void;
  /**
   * Run the query as it stands. `sentence` says it in words when a template or the builder wrote
   * it and nobody has changed it since.
   */
  onRun(query: string, sentence: string | null): void;
  /** The query that is running: it is not run again meanwhile, and another takes its place. */
  running: string | null;
  /** What was wrong with the query last run, until it is changed. */
  problem: CypherMistake | null;
  /** `null` while it is being read. */
  vocabulary: CypherVocabulary | null;
  /** Check a query without running it: `null` when nothing is wrong. */
  check(query: string): Promise<CypherMistake | null>;
  /** Run the query with nothing to narrow it, which was all that was wrong with it. */
  onEverywhere(): void;
  /**
   * Names in the drives that say `text`, best first, at most ten; with `collection`, of folders
   * alone or of files alone, so the ten are ones that fit.
   */
  titles(text: string, collection?: boolean): Promise<CypherTitle[]>;
  /** Down past the last line, or Escape with nothing of the panel's own left to close. */
  onLeave(to: "answer" | "bar"): void;
  /**
   * Where the panel's help stands: under the bar's tabs, so what is read and what Tab goes to have
   * one order. `null` until that is there; without it, under the field.
   */
  below?: HTMLElement | null;
}
