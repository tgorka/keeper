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
    for (const outcome of ["proposed", "accepted", "pending_visibility"]) {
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

  it("never reads a pending outcome as proposed: a failed send, a terminal refusal, a fence", () => {
    // `Pending { cause }`: the send failed.
    expect(
      verdictOf(proposal({ outcome: "pending", cause: "graph_unavailable", code: null })),
    ).toEqual({
      kind: "refused",
      sentence: "keeper could not send this proposal: graph_unavailable.",
    });
    // `TechnicalRefusal`, `IdempotencyMismatch`, `Unsupported`: a `state` with its `code`.
    expect(
      verdictOf(
        proposal({
          outcome: "pending",
          state: "IdempotencyMismatch",
          code: "idempotency_mismatch",
        }),
      ),
    ).toEqual({
      kind: "refused",
      sentence: "keeper could not send this proposal: idempotency_mismatch.",
    });
    expect(verdictOf(proposal({ outcome: "pending", state: "Unsupported" }))).toEqual({
      kind: "refused",
      sentence: "keeper could not send this proposal: Unsupported.",
    });
    // A fenced domain: nothing the answer says stands.
    expect(verdictOf({ ...proposal({ outcome: "proposed", code: null }), fenced: true })).toEqual({
      kind: "refused",
      sentence: "keeper could not send this proposal: this drive is fenced on this device.",
    });
  });
});
