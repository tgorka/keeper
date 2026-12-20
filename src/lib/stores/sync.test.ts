import { describe, expect, it } from "vitest";
import { SYNC_UNKNOWN_ERROR, syncErrorMessage } from "@/lib/stores/sync";

describe("syncErrorMessage", () => {
  it("uses the Rust-authored message", () => {
    expect(syncErrorMessage({ code: "internal", message: "branch must not be empty" })).toBe(
      "branch must not be empty",
    );
  });

  it("falls back honestly for a rejection with nothing readable", () => {
    expect(syncErrorMessage(undefined)).toBe(SYNC_UNKNOWN_ERROR);
    expect(syncErrorMessage({ message: " " })).toBe(SYNC_UNKNOWN_ERROR);
  });
});
