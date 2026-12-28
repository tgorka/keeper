/**
 * What a person is told of an operation on a drive that was not done, by the reason Rust gives (`keeper_files::module::code_of`). The
 * Core API's own message is a program's: "refused: Forbidden". The words are those of `keeper_files::organise::sentence`, and both are
 * held against `refused_deletes.json`, where Rust's tests write down what it really sends.
 */
import { isCoreError } from "@/lib/core";

const NOT_IN_THIS_WINDOW =
  "Changes to this drive go through review, which this window does not send.";
export const NO_ANSWER_YET =
  "Sent; the server's answer has not arrived yet. Look again in a moment.";

const SENTENCES: Readonly<Record<string, string>> = {
  offline: "The server could not be reached, so nothing was changed.",
  unanswered: NO_ANSWER_YET,
  forbidden: "You may not change this drive.",
  outside_roots: "You may not change this drive.",
  propose_required: NOT_IN_THIS_WINDOW,
  approval_required: NOT_IN_THIS_WINDOW,
  conflict: "It was changed elsewhere first. Look at the folder again and retry.",
  "files.changed": "It was changed elsewhere first. Look at the folder again and retry.",
  not_found: "It is no longer in this drive.",
};
/** Their message is the sentence already (`LocalRefusal::sentence`). */
const SAID_BY_RUST = new Set(["modified"]);

/** The sentence for `error`, or `fallback` where it has none: a program's words are no answer to a person. */
export function fileRefusal(error: unknown, fallback: string): string {
  if (!isCoreError(error)) return fallback;
  if (SAID_BY_RUST.has(error.reason) && error.message !== "") return error.message;
  return SENTENCES[error.reason] ?? fallback;
}

/** What says for certain that nothing was done. Whatever else came back, or nothing at all, the server may have done it. */
const CERTAIN: ReadonlySet<string> = new Set([
  "CONFLICT",
  "NOT_FOUND",
  "REFUSED",
  "INVALID_ARGUMENT",
]);
export const wasRefused = (error: unknown): boolean =>
  isCoreError(error) && (CERTAIN.has(error.code) || error.reason === "offline");
