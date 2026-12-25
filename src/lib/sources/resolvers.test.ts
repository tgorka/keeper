/**
 * The one list of what opening a node does, by its locator's kind (graph-modules E07 S1, D-83), against the
 * contract's kinds; and that no operation opens an address for a program (E07-REQ-17).
 */
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { loadCatalogueOperations } from "@/test/catalogue";
import { OUTSIDE } from "../../../dev/river-fixture";
import { openingOf, RESOLVERS } from "./resolvers";

const LOCATOR_RS = "src-tauri/crates/keeper-graph-protocol/src/locator.rs";
/** What may leave keeper through Rust, which `keeper_core::platform::open_source` is held to as well. */
const VECTORS = JSON.parse(
  readFileSync(
    join(process.cwd(), "src-tauri/crates/keeper-core/src/platform/open-source-vectors.json"),
    "utf8",
  ),
) as { kind: string; address: string; opens: string }[];

/** The contract's kinds, as its crate lists them: a text, or the name of one it has as a constant. */
function contractKinds(): string[] {
  const rust = readFileSync(join(process.cwd(), LOCATOR_RS), "utf8");
  const [, count, list] = /pub const KINDS: \[&str; (\d+)\] = \[([^\]]+)\]/.exec(rust) ?? [];
  if (list === undefined) throw new Error(`${LOCATOR_RS} has no KINDS to read`);
  const kinds = [...list.matchAll(/"([^"]+)"|([A-Z_]+)/g)].map(([, kind, constant]) => {
    const text = new RegExp(`pub const ${constant}: &str = "([^"]+)"`).exec(rust)?.[1];
    if (kind === undefined && text === undefined) throw new Error(`${constant} has no text`);
    return kind ?? (text as string);
  });
  expect(kinds).toHaveLength(Number(count));
  return kinds;
}

const COPY = { how: "copy" };

describe("the list of resolvers (E07-REQ-05)", () => {
  it("has every kind of the contract, once", () => {
    const listed = Object.keys(RESOLVERS);
    for (const kind of contractKinds()) {
      expect(
        listed,
        `The contract's kind "${kind}" is not in RESOLVERS (src/lib/sources/resolvers.ts). Give it one entry there: ` +
          `what opening it does, or \`copied\` while nothing of keeper's opens it, which shows its address ` +
          "with Copy. Then give it a node in OUTSIDE (dev/river-fixture.ts) and a line in docs/river.md.",
      ).toContain(kind);
    }
    for (const kind of listed) {
      expect(
        contractKinds(),
        `RESOLVERS has "${kind}", which is no kind of the contract (KINDS in ${LOCATOR_RS}).`,
      ).toContain(kind);
    }
  });

  it("has a node of every kind outside keeper in the fixture, and one of a kind nobody knows", () => {
    const outside = contractKinds().filter((kind) => kind !== "internal");
    expect(OUTSIDE.map(({ kind }) => kind).sort()).toEqual([...outside, "carrier_pigeon"].sort());
  });
});

describe("what opening does", () => {
  it("hands a web page to the browser as it is written, and nothing else", () => {
    const address = "https://Example.org/a?b=c#d";
    expect(openingOf("https", address)).toEqual({ how: "browser", address });
    // What lets the webview open one reads the scheme in small letters alone (`capabilities/`).
    expect(openingOf("https", `HTTPS${address.slice(5)}`)).toEqual({ how: "browser", address });
    // The contract takes any address with the kind `https`.
    for (const address of ["file:///etc/passwd", "s3://b/k", "javascript:alert(1)", "/srv", ""]) {
      expect(openingOf("https", address), address).toEqual(COPY);
    }
  });

  it("opens a repository's page without the .git at its end, and copies its other addresses (E07-REQ-07)", () => {
    const page = (address: string) => ({ how: "browser", address });
    for (const [address, opened] of [
      ["https://host.example/o/r.git", page("https://host.example/o/r")],
      ["https://host.example/o/r.GIT", page("https://host.example/o/r")],
      ["HTTPS://host.example/o/r", page("https://host.example/o/r")],
      // No end of a repository's path: a name of its own, a folder, a site, a parameter.
      ["https://host.example/o/r.git/tree", page("https://host.example/o/r.git/tree")],
      ["https://host.example/.git", page("https://host.example/.git")],
      ["https://host.git", page("https://host.git")],
      ["https://host.example/o?r=a.git", page("https://host.example/o?r=a.git")],
      ["git://host.example/o/r.git", COPY],
      ["ssh://host.example/o/r.git", COPY],
      ["host.example:/srv/r.git", COPY],
    ] as const) {
      expect(openingOf("git", address), address).toEqual(opened);
    }
  });

  it("offers what Rust lets leave, and nothing else (E07-REQ-08, E07-REQ-10)", () => {
    expect(VECTORS.length).toBeGreaterThan(20);
    for (const { kind, address, opens } of VECTORS) {
      expect(openingOf(kind, address), `${kind} ${address}`).toEqual({ how: opens });
    }
  });

  it("opens a drive's file in keeper, and copies what nothing here opens (E07-REQ-06)", () => {
    expect(openingOf("internal", "files:tgdrive/e")).toEqual({ how: "viewer" });
    for (const kind of ["program", "s3", "relational", "ssh_fs", "local_fs"]) {
      // A program's address is one of its own kind, and a web page's is none.
      expect(openingOf(kind, "https://example.org"), kind).toEqual(COPY);
    }
    for (const kind of ["carrier_pigeon", "constructor", "__proto__", "", null, undefined]) {
      expect(openingOf(kind, "https://example.org"), String(kind)).toEqual(COPY);
    }
  });
});

describe("the catalogue (E07-REQ-17)", () => {
  /** Every member a schema names, at any depth. */
  function members(schema: unknown): string[] {
    if (Array.isArray(schema)) return schema.flatMap(members);
    if (typeof schema !== "object" || schema === null) return [];
    return Object.entries(schema).flatMap(([key, value]) => [
      ...(key === "properties" && typeof value === "object" && value !== null
        ? Object.keys(value)
        : []),
      ...members(value),
    ]);
  }
  const ADDRESS = /address|url|uri|href|link|locator|scheme|browser/i;

  it("has no operation that opens an address: one keeps it in the graph, one reads keeper's own links", () => {
    const takes = loadCatalogueOperations().flatMap(({ id, input }) => {
      const named = [...new Set(members(input).filter((name) => ADDRESS.test(name)))];
      return named.length === 0 ? [] : [[id, ...named]];
    });
    expect(takes).toEqual([
      ["graph.edit", "address"],
      ["link.resolve", "link"],
    ]);
  });
});
