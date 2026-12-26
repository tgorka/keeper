import { describe, expect, it } from "vitest";
import vectors from "../../../src-tauri/crates/keeper-settings/src/journey-command-vectors.json";
import { admitsCommand, COMMAND_MAX, commandOf, folded, freeCommand } from "./command-name";

describe("the command of a saved thing, as Rust makes it", () => {
  it.each(vectors.made)("%j makes /%s", (title, name) => {
    expect(commandOf(title)).toBe(name);
    expect(admitsCommand(name)).toBe(true);
  });

  it("folds what is typed the same way, its dashes kept", () => {
    expect(folded("Żó")).toBe("zo");
    expect(folded("Ærø-Straße-2")).toBe("aero-strasse-2");
  });

  it("holds a name to the same grammar", () => {
    expect(vectors.admitted.filter((name) => !admitsCommand(name))).toEqual([]);
    expect(vectors.refused.filter(admitsCommand)).toEqual([]);
  });

  it("gives a taken name a number, within the bound", () => {
    expect(freeCommand("plan", () => false)).toBe("plan");
    expect(freeCommand("plan", (name) => ["plan", "plan-2"].includes(name))).toBe("plan-3");
    const long = "a".repeat(COMMAND_MAX);
    expect(freeCommand(long, (name) => name === long)).toBe(`${"a".repeat(COMMAND_MAX - 2)}-2`);
  });
});
