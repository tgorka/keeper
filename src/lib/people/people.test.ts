/** The people of a drive as its graph answers them (Companion E05 S6, E05-REQ-04, E05-REQ-05). */
import { afterEach, describe, expect, it, vi } from "vitest";
import { type CoreClient, resetCoreClientForTest } from "@/lib/core";
import {
  drivesHere,
  isUnusual,
  PEOPLE_MOST,
  pathOf,
  peopleOf,
  plain,
  readPeople,
  shortAddress,
  spelling,
} from "./people";

const row = (id: string, title: string, extra: unknown) => [
  { kind: "node", text: title, value: id, nodes: [{ node: { id, title } }], relations: [] },
  { kind: "map", text: "", value: extra, nodes: [], relations: [] },
];
const answer = (rows: unknown[], parts: object = {}) => ({
  ok: true,
  rows,
  truncated: false,
  ...parts,
});

function core(answers: Record<string, (input: never) => unknown>) {
  const call = vi.fn(async (operation: string, input: unknown) => {
    const say = answers[operation];
    if (say === undefined)
      throw { code: "UNKNOWN_OPERATION", reason: "", message: "no", retryable: false };
    return say(input as never);
  });
  resetCoreClientForTest({ call } as unknown as CoreClient);
  return call;
}
const HARBOR = { server: "https://hq.example", domain: "harbor" };
const domains = () => ({ domains: [HARBOR, { ...HARBOR, domain: "family" }] });

afterEach(() => resetCoreClientForTest());

describe("the people of a drive", () => {
  it("are its person notes, by name, with their handles as written", async () => {
    const call = core({
      "graph.cypher": () =>
        answer([
          row("n2", "Bo", { handles: "bo@example.org" }),
          row("n1", "Ada", {
            handles: ["matrix:u/ada:example.org", " ", 48, "matrix:u/ada:example.org"],
          }),
          row("n3", "Cy", null),
          row("n4", "Dot", { handles: { matrix: "x" } }),
        ]),
    });
    const { people, more } = await readPeople(HARBOR);
    expect(more).toBe(false);
    expect(people.map(({ domain, node, name, handles }) => [domain, node, name, handles])).toEqual([
      ["harbor", "n1", "Ada", ["matrix:u/ada:example.org", "48"]],
      ["harbor", "n2", "Bo", ["bo@example.org"]],
      ["harbor", "n3", "Cy", []],
      ["harbor", "n4", "Dot", []],
    ]);
    expect(call).toHaveBeenCalledTimes(1);
    expect(call.mock.calls[0][1]).toMatchObject({ target: HARBOR, limit: PEOPLE_MOST });
  });

  it("are two people where two drives have the same handle", async () => {
    core({
      "app.domains": domains,
      "graph.cypher": () => answer([row("n1", "Ada", { handles: ["ada@example.org"] })]),
    });
    const both = [...(await peopleOf("harbor")), ...(await peopleOf("family"))];
    expect(both.map(({ domain }) => domain)).toEqual(["harbor", "family"]);
  });

  it("says that there are more than it lists, and why it could not list any", async () => {
    core({ "app.domains": domains, "graph.cypher": () => answer([], { truncated: true }) });
    expect((await readPeople(HARBOR)).more).toBe(true);
    core({
      "app.domains": domains,
      "graph.cypher": () => answer([], { ok: false, problem: { message: "x" } }),
    });
    await expect(peopleOf("harbor")).rejects.toThrow("The people of harbor could not be read.");
    core({ "app.domains": domains });
    await expect(peopleOf("harbor")).rejects.toThrow("The people of harbor could not be read.");
    await expect(peopleOf("nowhere")).rejects.toThrow("The people of nowhere could not be read.");
  });

  it("lists each drive of this device once", async () => {
    core({ "app.domains": () => ({ domains: [HARBOR, HARBOR] }) });
    expect(await drivesHere()).toEqual([HARBOR]);
  });
});

describe("a note's path", () => {
  const person = { domain: "harbor", node: "n1", name: "Ada", handles: [] };
  const file = { id: "e1", drive: "main", path: "people/ada.md", name: "ada.md", kind: "file" };

  it("comes from its entry in the listing of its folder", async () => {
    const call = core({
      "app.domains": domains,
      "graph.view_node": ({ node }: { node: string }) =>
        node === "n1"
          ? { locator: { entry_id: "e1" }, parent: { id: "f1" }, properties: [] }
          : { locator: null, properties: [{ key: "okf:directory", value: "files:harbor/d1" }] },
      "files.ls": ({ entry }: { entry: string }) =>
        entry === "d1" ? { entries: [file] } : { entries: [] },
    });
    expect(await pathOf(person)).toBe("people/ada.md");
    expect(call.mock.calls.map(([operation]) => operation)).not.toContain("files.get");
  });

  it("is found at the top of a drive too, and is null when it is nowhere", async () => {
    const top = {
      "app.domains": domains,
      "graph.view_node": () => ({ locator: { entry_id: "e1" }, parent: null, properties: [] }),
      "files.drives": () => ({ drives: [{ name: "main", root_id: "r1" }] }),
    };
    core({ ...top, "files.ls": () => ({ entries: [{ ...file, path: "ada.md" }] }) });
    expect(await pathOf(person)).toBe("ada.md");
    core({ ...top, "files.ls": () => ({ entries: [] }) });
    expect(await pathOf(person)).toBeNull();
  });
});

it("shows what a note hides in a name instead of obeying it", () => {
  expect(plain("Ada\u202E gro.live\u200B\n")).toBe("Ada\uFFFD gro.live\uFFFD\uFFFD");
  expect(plain("Żółć Ådä 李")).toBe("Żółć Ådä 李");
  for (const blank of ["\u3164", "\u115F", "\uFFA0", "\u2800", "\u034F", "\u200D"]) {
    expect(plain(`a${blank}b`), blank.codePointAt(0)?.toString(16)).toBe("a\uFFFDb");
  }
  // What joins is no secret where it joins something.
  for (const name of ["Ada 👩🏽‍💻", "Bo ❤️", "می‌خواهم"]) expect(plain(name)).toBe(name);
});

describe("an address", () => {
  // The first letter after the sign is of another alphabet.
  const alike = "@\u0430na:example.org";

  it("is spelled so that no other one ever looks the same", () => {
    expect(isUnusual("@ana:example.org")).toBe(false);
    expect(isUnusual(alike)).toBe(true);
    expect(shortAddress(alike)).toBe("@\\u{430}na:example.org");
    expect(shortAddress("@a\u200Bna:h")).toBe("@a\\u{200b}na:h");
    expect(spelling(alike).join("")).toBe("@\\u{430}na:example.org");
  });

  it("is cut in its middle where others stand after it, and whole where it is spelled", () => {
    const [one, other] = ["1", "2"].map((n) => `@${"a".repeat(60)}${n}${"b".repeat(60)}:h`);
    expect(shortAddress(one)).toBe(shortAddress(other));
    expect(shortAddress(one)).toMatch(/^@a+…b+:h$/);
    expect(spelling(one)).not.toEqual(spelling(other));
    expect(spelling(one).join("")).toBe(one);
    // No line is longer than a row shows, and none breaks a letter's number.
    const lines = spelling(`@${"\u0430".repeat(40)}:h`);
    expect(Math.max(...lines.map((line) => line.length))).toBeLessThanOrEqual(36);
    expect(lines.every((line) => /^([@:h]|\\u\{430\})+$/.test(line))).toBe(true);
  });
});
