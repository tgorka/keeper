import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { fileRefusal, wasRefused } from "./files-refusal";

interface Told {
  code: string;
  reason: string;
  message: string;
  retryable: boolean;
  sentence: string;
}
/** What Rust's own tests hold its errors against (`tests/integration/versions.rs`): the errors as they are really sent. */
const TOLD: Record<string, Told> = JSON.parse(
  readFileSync(
    resolve(
      import.meta.dirname,
      "../../src-tauri/crates/keeper-files/tests/integration/refused_deletes.json",
    ),
    "utf8",
  ),
);

describe("a delete that was not done", () => {
  it.each(Object.entries(TOLD))("is told in Rust's words for a person: %s", (_, told) => {
    const { sentence, ...error } = told;
    expect(fileRefusal(error, "something else")).toBe(sentence);
  });

  it("may have been done only where nobody said that it was not", () => {
    const open = Object.entries(TOLD).filter(([, { sentence: _, ...error }]) => !wasRefused(error));
    expect(open.map(([name]) => name)).toEqual(["unanswered"]);
    const lost = { code: "UNAVAILABLE", reason: "host_disconnected", message: "", retryable: true };
    for (const error of [lost, { ...lost, code: "INTERNAL", reason: "row" }, new Error("gone")]) {
      expect(wasRefused(error)).toBe(false);
    }
  });

  it("is told in no program's words", () => {
    const odd = { code: "INTERNAL", reason: "row", message: "unreadable row: 7", retryable: false };
    expect(fileRefusal(odd, "keeper could not delete it.")).toBe("keeper could not delete it.");
    expect(fileRefusal(new Error("boom"), "keeper could not delete it.")).toBe(
      "keeper could not delete it.",
    );
  });
});
