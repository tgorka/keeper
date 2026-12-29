/**
 * What a comparison of two texts calls them (graph-modules E09 S1, E12 S4). It is one comparison, drawn by
 * `file-versions.tsx`: two versions are an older one and a newer one, and of a file that was changed on two
 * sides neither is newer, so there each line is said to stand here or outside, or in the file or its copy.
 */
import type { ComparedLine, ComparedPart, TextComparison } from "@/lib/core/gen/operations";

export interface ComparedWords {
  /** How many lines differ, in a sentence. */
  counted(text: TextComparison): string;
  /** What differs in the line ends, which are no part of the lines shown. */
  ends(text: TextComparison): string | null;
  /** Where a part stands in either text. */
  place(part: ComparedPart): string;
  /** What is spoken before a line. */
  spoken: Record<ComparedLine["change"], string>;
  /** What each of the two is called, and both, where their times do not say it. */
  names: readonly [string, string];
  title?: string;
}

const lines = (count: number): string => `${count} ${count === 1 ? "line" : "lines"}`;

/** A file's own text and the one from outside that stands beside it. */
export const SIDE_WORDS: ComparedWords = {
  counted: ({ added, removed }) =>
    added === 0 && removed === 0
      ? "No line differs."
      : `${lines(removed)} only here (−), ${lines(added)} only outside (+).`,
  ends: ({ from_ends: here, to_ends: outside }) =>
    here.lines === outside.lines && here.last === outside.last
      ? null
      : "The two end their lines in another way.",
  place: ({ from_line: here, to_line: outside }) =>
    `From line ${here} here, line ${outside} outside`,
  spoken: { same: "", added: "Only outside: ", removed: "Only here: " },
  names: ["Here", "Outside"],
  title: "Here and outside",
};

/** A file and the conflict copy that lies beside it: each is a version of the one it was. */
export const COPY_WORDS: ComparedWords = {
  counted: ({ added, removed }) =>
    added === 0 && removed === 0
      ? "No line differs."
      : `${lines(removed)} only in the file (−), ${lines(added)} only in the copy (+).`,
  ends: SIDE_WORDS.ends,
  place: ({ from_line: file, to_line: copy }) =>
    `From line ${file} of the file, line ${copy} of the copy`,
  spoken: { same: "", added: "Only in the copy: ", removed: "Only in the file: " },
  names: ["The file", "The copy"],
  title: "The file and the copy",
};
