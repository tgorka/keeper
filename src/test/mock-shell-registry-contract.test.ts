/**
 * The dev harness answers `shell_registry` with the committed snapshot
 * (story 124.1-AC6): `catalogue/shell-registry.json`, which `keeper-cli`'s
 * test writes from the modules it composes and the shell's own test holds
 * its answer to. A rig answer that drifted from it would show a registry no
 * binary has.
 */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { MOCK_SHELL_REGISTRY } from "../../dev/mock-shell";

const COMMITTED: unknown = JSON.parse(
  readFileSync(resolve(import.meta.dirname, "../../catalogue/shell-registry.json"), "utf8"),
);

describe("the mock shell's shell_registry (124.1-AC6)", () => {
  it("is the committed registry snapshot", () => {
    expect(MOCK_SHELL_REGISTRY).toEqual(COMMITTED);
  });
});
