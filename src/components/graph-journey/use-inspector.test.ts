/**
 * How the inspector reads a `graph.edit` answer (review finding 1): the person's door's
 * `{ok, kept, sentence}` and a proposing door's `graph.propose` document (`module.rs` `applied()`).
 */
import { describe, expect, it } from "vitest";
import { verdictOf } from "./use-inspector";

const proposal = (outcome: unknown) => ({
  ok: true,
  request_id: "r",
  descriptor: "d",
  outcome,
  fenced: null,
});

describe("verdictOf", () => {
  it("saves only what the person's door kept", () => {
    expect(verdictOf({ ok: true, kept: true, sentence: "Saved." })).toEqual({ kind: "kept" });
    expect(verdictOf({ ok: true, kept: false, sentence: "Waits." })).toEqual({
      kind: "refused",
      sentence: "Waits.",
    });
    expect(verdictOf({ ok: false, kept: false, sentence: "No." })).toEqual({
      kind: "refused",
      sentence: "No.",
    });
  });

  it("reads a proposal the server holds as proposed", () => {
    for (const outcome of ["proposed", "accepted", "pending", "pending_visibility"]) {
      expect(verdictOf(proposal({ outcome, code: null }))).toEqual({ kind: "proposed" });
    }
  });

  it("refuses a rejected or conflicting proposal, an unread outcome and a refusal", () => {
    expect(
      verdictOf(proposal({ outcome: "rejected", reason: "invalid_change", detail: {} })),
    ).toEqual({
      kind: "refused",
      sentence: "keeper rejected this proposal: invalid_change.",
    });
    expect(verdictOf(proposal({ outcome: "conflict", detail: {} }))).toMatchObject({
      kind: "refused",
    });
    expect(verdictOf(proposal({ ok: false, error: "pending", detail: "No answer yet." }))).toEqual({
      kind: "refused",
      sentence: "No answer yet.",
    });
    expect(verdictOf({ ok: false, error: "refused", detail: "Fenced." })).toEqual({
      kind: "refused",
      sentence: "Fenced.",
    });
    expect(verdictOf(proposal({ outcome: "something_new" })).kind).toBe("refused");
    expect(verdictOf(null).kind).toBe("refused");
  });
});
