/**
 * Parser table, Tab completion table, and anti-search guard tests (epic-commands, C3-REQ-02..05).
 */
import { describe, expect, it, vi } from "vitest";
import type { PlatformDisclosureVm } from "@/lib/ipc/gen/PlatformDisclosureVm";
import type { RegistryCommandVm } from "@/lib/ipc/gen/RegistryCommandVm";
import { platformStore } from "@/lib/stores/platform";
import { openNixi } from "./nixi";
import {
  commandCompletions,
  commandSummary,
  type DrivesLookup,
  isCommandInput,
  parseCommand,
} from "./parser";

const COMMANDS: readonly RegistryCommandVm[] = [
  {
    declaredBy: "app",
    module: "app",
    action: "nixi",
    aliases: ["/nixi"],
    argument: "text",
  },
  {
    declaredBy: "graph",
    module: "graph",
    action: "cypher",
    aliases: ["cypher", "/cypher"],
    argument: "none",
  },
  {
    declaredBy: "app",
    module: "recordings",
    action: "new",
    aliases: ["recording", "/recording"],
    argument: "drive",
  },
];

const DRIVES: DrivesLookup = (module) => (module === "recordings" ? ["alpha", "beta"] : []);

describe("isCommandInput: never lets commands or unknown commands reach graph.search (C3-REQ-05)", () => {
  it.each([
    ["recordings::new", true],
    ["recordings::new::alpha", true],
    ["recordings::new::", true],
    ["recordings::", true],
    ["recording::alpha", true],
    ["recording::", true],
    ["graph::cypher", true],
    ["cypher::extra", true],
    ["/cypher", true],
    ["/recording alpha", true],
    ["/nixi", true],
    ["/nixi check the logs", true],
    ["/", true],
    ["/ni", true],
    ["/unknown", true],
    ["/unknown some text", true],
    // A word of digits and of any script is an attempt too (E02-REQ-15).
    ["/plan-2027", true],
    ["/2026", true],
    ["/żółw", true],
    ["/日本 words", true],
    ["/-x", true],
    ["/nixi::alpha", true],
    ["recordings::bogus", true],
    ["recordings::new::missing", true],
    ["recordings::new::alpha::extra", true],
    // Ordinary searches and Cypher stay non-commands.
    ["", false],
    ["   ", false],
    ["Boat", false],
    // A word that is also an alias, code and paths are things to search for.
    ["recording", false],
    ["cypher", false],
    ["std::vec", false],
    ["how does foo::bar work", false],
    ["unknown::action", false],
    ["::broken", false],
    ["/etc/hosts", false],
    ["/2026/notes", false],
    ["/żółw/plan", false],
    ["/etc/hosts words", false],
    ["//", false],
    ["rec", false],
    ["recording notes", false],
    ["cypher query tutorial", false],
    ["notes/2026", false],
    ["//escaped", false],
    ["/* comment */ MATCH (n) RETURN n", false],
    ["MATCH (n) WHERE n.code = 'a::b' RETURN n", false],
  ])("classifies %j as command=%s", (input, expected) => {
    expect(isCommandInput(input, COMMANDS)).toBe(expected);
  });

  it("takes > for a command where keeper has some, and on a phone for text", () => {
    expect(isCommandInput("> sync", COMMANDS)).toBe(true);
    const { disclosure } = platformStore.getState();
    platformStore.setState({ disclosure: {} as PlatformDisclosureVm });
    expect(isCommandInput("> sync", COMMANDS)).toBe(false);
    platformStore.setState({ disclosure });
  });
});

describe("parseCommand: parser table (C3-REQ-03, C3-REQ-04, C3-REQ-05)", () => {
  it("parses recordings::new with and without drive and via alias recording", () => {
    expect(parseCommand("recordings::new", COMMANDS, DRIVES)).toEqual({
      kind: "run",
      command: COMMANDS[2],
      drive: null,
      text: "",
    });
    expect(parseCommand("recordings::new::alpha", COMMANDS, DRIVES)).toEqual({
      kind: "run",
      command: COMMANDS[2],
      drive: "alpha",
      text: "",
    });
    expect(parseCommand("recordings::new::BETA", COMMANDS, DRIVES)).toEqual({
      kind: "run",
      command: COMMANDS[2],
      drive: "beta",
      text: "",
    });
    expect(parseCommand("/recording", COMMANDS, DRIVES)).toEqual({
      kind: "run",
      command: COMMANDS[2],
      drive: null,
      text: "",
    });
    expect(parseCommand("/recording Beta", COMMANDS, DRIVES)).toEqual({
      kind: "run",
      command: COMMANDS[2],
      drive: "beta",
      text: "",
    });
    expect(parseCommand("/recording gamma", COMMANDS, DRIVES)).toMatchObject({
      kind: "error",
      code: "unknown",
    });
    expect(parseCommand("recording::beta", COMMANDS, DRIVES)).toEqual({
      kind: "run",
      command: COMMANDS[2],
      drive: "beta",
      text: "",
    });
  });

  it("parses /cypher and graph::cypher", () => {
    expect(parseCommand("/cypher", COMMANDS, DRIVES)).toEqual({
      kind: "run",
      command: COMMANDS[1],
      drive: null,
      text: "",
    });
    expect(parseCommand("graph::cypher", COMMANDS, DRIVES)).toEqual({
      kind: "run",
      command: COMMANDS[1],
      drive: null,
      text: "",
    });
  });

  it("parses /nixi with and without draft text", () => {
    expect(parseCommand("/nixi check the logs", COMMANDS, DRIVES)).toEqual({
      kind: "run",
      command: COMMANDS[0],
      drive: null,
      text: "check the logs",
    });
    expect(parseCommand("/nixi", COMMANDS, DRIVES)).toEqual({
      kind: "run",
      command: COMMANDS[0],
      drive: null,
      text: "",
    });
  });

  it("refuses unknown, ill-formed, and ambiguous commands", () => {
    expect(parseCommand("/unknown hello", COMMANDS, DRIVES)).toMatchObject({
      kind: "error",
      code: "unknown",
    });
    expect(parseCommand("recordings::bogus", COMMANDS, DRIVES)).toMatchObject({
      kind: "error",
      code: "unknown",
    });
    expect(parseCommand("recordings::new::gamma", COMMANDS, DRIVES)).toMatchObject({
      kind: "error",
      code: "unknown",
    });
    expect(parseCommand("cypher::alpha", COMMANDS, DRIVES)).toMatchObject({
      kind: "error",
      code: "ill-formed",
    });
    expect(parseCommand("graph::cypher::alpha", COMMANDS, DRIVES)).toMatchObject({
      kind: "error",
      code: "ill-formed",
    });
    expect(parseCommand("recordings::new::alpha::extra", COMMANDS, DRIVES)).toMatchObject({
      kind: "error",
      code: "ill-formed",
    });

    const ambiguousDrives: DrivesLookup = () => ["alpha, main", "alpha, archive"];
    expect(parseCommand("recordings::new::alpha", COMMANDS, ambiguousDrives)).toMatchObject({
      kind: "error",
      code: "ambiguous",
    });
  });

  it("marks incomplete prefixes as incomplete rather than search", () => {
    expect(parseCommand("recordings::", COMMANDS, DRIVES)).toMatchObject({ kind: "incomplete" });
    expect(parseCommand("recordings::n", COMMANDS, DRIVES)).toMatchObject({ kind: "incomplete" });
    expect(parseCommand("recordings::new::", COMMANDS, DRIVES)).toMatchObject({
      kind: "incomplete",
    });
    expect(parseCommand("/", COMMANDS, DRIVES)).toMatchObject({ kind: "incomplete" });
    expect(parseCommand("/ni", COMMANDS, DRIVES)).toMatchObject({ kind: "incomplete" });
  });

  it("returns none for ordinary search queries", () => {
    expect(parseCommand("Boat", COMMANDS, DRIVES)).toEqual({ kind: "none" });
    expect(parseCommand("recording", COMMANDS, DRIVES)).toEqual({ kind: "none" });
    expect(parseCommand("recording notes", COMMANDS, DRIVES)).toEqual({ kind: "none" });
    expect(parseCommand("std::vec", COMMANDS, DRIVES)).toEqual({ kind: "none" });
    expect(parseCommand("//not-a-command", COMMANDS, DRIVES)).toEqual({ kind: "none" });
  });
});

describe("commandCompletions: Tab completes module, action and drive (C3-REQ-02)", () => {
  it("steps through module -> action -> drive for recordings", () => {
    const step1 = commandCompletions("rec", COMMANDS, DRIVES);
    expect(step1.map((s) => s.insert)).toEqual(["recordings::", "recordings::new"]);

    const step2 = commandCompletions("recordings::", COMMANDS, DRIVES);
    expect(step2.map((s) => s.insert)).toEqual(["recordings::new"]);

    const step3 = commandCompletions("recordings::new", COMMANDS, DRIVES);
    expect(step3.map((s) => s.insert)).toEqual(["recordings::new::alpha", "recordings::new::beta"]);

    const step3b = commandCompletions("recordings::new::be", COMMANDS, DRIVES);
    expect(step3b.map((s) => s.insert)).toEqual(["recordings::new::beta"]);

    expect(commandCompletions("recordings::new::beta", COMMANDS, DRIVES)).toEqual([]);
  });

  it("completes drives after the recording alias too", () => {
    expect(commandCompletions("recording::", COMMANDS, DRIVES).map((s) => s.insert)).toEqual([
      "recording::alpha",
      "recording::beta",
    ]);
    expect(commandCompletions("/recording b", COMMANDS, DRIVES).map((s) => s.insert)).toEqual([
      "recordings::new::beta",
    ]);
    expect(commandCompletions("recording::al", COMMANDS, DRIVES).map((s) => s.insert)).toEqual([
      "recording::alpha",
    ]);
  });

  it("completes cypher and /nixi without hijacking unrelated search words", () => {
    expect(commandCompletions("cy", COMMANDS, DRIVES).map((s) => s.insert)).toEqual([
      "graph::cypher",
    ]);
    expect(commandCompletions("/cy", COMMANDS, DRIVES).map((s) => s.insert)).toEqual(["/cypher"]);
    expect(commandCompletions("/ni", COMMANDS, DRIVES).map((s) => s.insert)).toEqual(["/nixi "]);
    expect(commandCompletions("/nixi hello", COMMANDS, DRIVES)).toEqual([]);
    // Does not suggest `app::` when typing ordinary words starting with "a".
    expect(commandCompletions("ap", COMMANDS, DRIVES)).toEqual([]);
    expect(commandCompletions("Boat", COMMANDS, DRIVES)).toEqual([]);
  });

  it("respects node-offered drives only (INV-1 / CV/AD-6)", () => {
    const onlyBeta: DrivesLookup = (m) => (m === "recordings" ? ["beta"] : []);
    expect(commandCompletions("recordings::new::", COMMANDS, onlyBeta).map((s) => s.label)).toEqual(
      ["beta"],
    );
  });

  it("summarizes runnable commands clearly", () => {
    const rec = parseCommand("recordings::new::alpha", COMMANDS, DRIVES);
    if (rec.kind !== "run") throw new Error("expected run");
    expect(commandSummary(rec)).toBe("Enter opens a new recording in alpha.");

    const nixi = parseCommand("/nixi hi", COMMANDS, DRIVES);
    if (nixi.kind !== "run") throw new Error("expected run");
    expect(commandSummary(nixi)).toContain("never sent");
  });
});

describe("openNixi: opens pinned conversation with draft or new conversation when unpinned (C3-REQ-04, C2-REQ-07, INV-2)", () => {
  it("passes trimmed draft as prompt-only when nothing is pinned", async () => {
    const open = vi.fn().mockResolvedValue(true);
    expect(await openNixi("  check the logs  ", open)).toBeNull();
    expect(open).toHaveBeenCalledExactlyOnceWith({ prompt: "check the logs" });
  });

  it("opens companion home without empty prompt when draft is empty and nothing is pinned", async () => {
    const open = vi.fn().mockResolvedValue(true);
    expect(await openNixi("   ", open)).toBeNull();
    expect(open).toHaveBeenCalledExactlyOnceWith({});
  });

  it("opens the pinned local conversation with draft filled in and never sent", async () => {
    const open = vi.fn().mockResolvedValue(true);
    const readPinned = () => ({ label: "Harbor guide", threadId: "t-berths", environmentId: null });
    expect(await openNixi("  check the logs  ", open, readPinned)).toBeNull();
    expect(open).toHaveBeenCalledExactlyOnceWith({
      threadId: "t-berths",
      prompt: "check the logs",
    });
  });

  it("opens a pinned linked environment conversation with environmentId and draft", async () => {
    const open = vi.fn().mockResolvedValue(true);
    const readPinned = async () => ({
      label: "Remote desk",
      threadId: "t-remote",
      environmentId: "env-peer",
    });
    expect(await openNixi("status?", open, readPinned)).toBeNull();
    expect(open).toHaveBeenCalledExactlyOnceWith({
      threadId: "t-remote",
      environmentId: "env-peer",
      prompt: "status?",
    });

    open.mockClear();
    expect(await openNixi("   ", open, readPinned)).toBeNull();
    expect(open).toHaveBeenCalledExactlyOnceWith({
      threadId: "t-remote",
      environmentId: "env-peer",
    });
  });

  it("returns refusal text when companion does not open or rejects", async () => {
    expect(await openNixi("hi", vi.fn().mockResolvedValue(false))).toMatch(/could not open/i);
    expect(
      await openNixi("hi", vi.fn().mockResolvedValue(false), () => ({
        label: "Harbor guide",
        threadId: "t-1",
        environmentId: null,
      })),
    ).toContain("Harbor guide");
    expect(await openNixi("hi", vi.fn().mockRejectedValue({ message: "Companion is off." }))).toBe(
      "Companion is off.",
    );
    expect(
      await openNixi(
        "hi",
        vi.fn().mockRejectedValue({
          message:
            "The other machine did not answer — it may be asleep or offline. Wake it up and try again.",
        }),
        () => ({ label: "Remote desk", threadId: "t-remote", environmentId: "env-peer" }),
      ),
    ).toContain("asleep");
  });
});
