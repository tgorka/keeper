import { mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { describe, expect, it, vi } from "vitest";
import {
  generate,
  OUTPUT_PATH,
  run,
  SNAPSHOT_PATH,
  TWINS_DIR,
  twinKeys,
  twinMatches,
} from "./gen-core-types";

/** A small snapshot: a query whose output names a ts-rs twin, and two modules' clashing names. */
const SNAPSHOT = `${JSON.stringify(
  {
    about: "test",
    operations: [
      {
        id: "demo.get",
        kind: "query",
        effect: "read",
        input: {
          type: "object",
          title: "GetInput",
          additionalProperties: false,
          properties: {
            id: { type: "string", description: "The id." },
            limit: { type: ["integer", "null"], format: "uint32", minimum: 0 },
            mode: { enum: ["fast", "slow"] },
            tags: { type: "array", items: { type: "string" } },
            at: { $ref: "#/$defs/Where" },
          },
          required: ["id"],
          $defs: {
            Where: {
              oneOf: [
                { type: "object", properties: { kind: { const: "here" } }, required: ["kind"] },
                { type: "string" },
              ],
            },
          },
        },
        output: {
          type: "object",
          title: "DemoVm",
          properties: { name: { type: "string" }, size: { type: "integer" } },
          required: ["name"],
        },
      },
      {
        id: "demo.follow",
        kind: "stream",
        effect: "read",
        input: {
          type: "object",
          title: "FollowInput",
          properties: { other: { type: "boolean" } },
        },
        output: true,
      },
      {
        id: "other.follow",
        kind: "stream",
        effect: "read",
        input: {
          type: "object",
          title: "FollowInput",
          properties: { other: { type: "boolean" } },
        },
        output: true,
      },
      {
        id: "other.get",
        kind: "query",
        effect: "read",
        input: {
          type: "object",
          title: "GetInput",
          properties: { other: { type: "string" } },
        },
        output: { type: "object", additionalProperties: { type: "number" } },
      },
    ],
  },
  null,
  2,
)}\n`;

const TWIN = `// ts-rs
/**
 * A demo.
 */
export type DemoVm = { name: string,
/**
 * Bytes.
 */
size: number | null, extra?: Array<{ a: string, b: number }>, };
`;

describe("gen-core-types (E01-REQ-07)", () => {
  it("writes each operation's kind, effect and types from its schemas", () => {
    const out = generate(SNAPSHOT, new Map([["DemoVm", TWIN]]));
    expect(out).toContain('import type { DemoVm } from "@/lib/ipc/gen/DemoVm";');
    expect(out).toMatch(/export const CATALOGUE_DIGEST = "[0-9a-f]{64}";/);
    expect(out).toContain(
      '  "demo.get": {\n    kind: "query";\n    effect: "read";\n    input: DemoGetInput;\n    output: DemoVm;\n  };',
    );
    // Two contents claim `GetInput`: the module's prefix tells them apart; one content, one type.
    expect(out).toContain("export type DemoGetInput = {");
    expect(out).toContain("export type OtherGetInput = {");
    expect(out).not.toContain("export type GetInput = ");
    expect(out.match(/export type FollowInput = /g)).toHaveLength(1);
    // Equal contents share one name, the first claim's; `true` reads `unknown`.
    expect(out).toContain("    input: FollowInput;\n    output: DemoFollowOutput;");
    expect(out).toContain("export type DemoFollowOutput = unknown;");
    expect(out).toContain(
      '  "other.get": {\n    kind: "query";\n    effect: "read";\n    input: OtherGetInput;\n    output: OtherGetOutput;',
    );
    expect(out).toContain("export type OtherGetOutput = Record<string, number>;");
    expect(out).toContain("  id: string;");
    expect(out).toContain("  limit?: number | null;");
    expect(out).toContain('  mode?: "fast" | "slow";');
    expect(out).toContain("  tags?: Array<string>;");
    expect(out).toContain("  at?: Where;");
    expect(out).toContain('export type Where = {\n  kind: "here";\n} | string;');
    expect(out).toContain("   * The id.");
  });

  it("imports a twin only when its keys are the schema's", () => {
    const keys = twinKeys(TWIN, "DemoVm");
    expect(keys).toEqual({ required: ["name", "size"], optional: ["extra"] });
    const schema = {
      type: "object",
      properties: { name: { type: "string" }, size: { type: "integer" } },
      required: ["name"],
    };
    expect(keys && twinMatches(schema, keys)).toBe(true);
    // A required key the schema does not name (accounts' `DomainsVm` beside `app.domains`'s).
    expect(twinMatches(schema, { required: ["name", "size", "left"], optional: [] })).toBe(false);
    // A property the twin lacks.
    expect(twinMatches(schema, { required: ["name"], optional: [] })).toBe(false);
    expect(twinKeys("export type DemoVm = string | number;", "DemoVm")).toBeNull();
  });

  it("is a pure function of the snapshot", () => {
    const twins = new Map([["DemoVm", TWIN]]);
    expect(generate(SNAPSHOT, twins)).toBe(generate(SNAPSHOT, twins));
    expect(generate(SNAPSHOT, new Map())).toContain("export type DemoVm = {");
  });

  it("--check passes on the generated file and fails on a hand edit", () => {
    const root = mkdtempSync(join(tmpdir(), "gen-core-types-"));
    mkdirSync(join(root, "catalogue"));
    mkdirSync(join(root, TWINS_DIR), { recursive: true });
    writeFileSync(join(root, SNAPSHOT_PATH), SNAPSHOT);
    writeFileSync(join(root, TWINS_DIR, "DemoVm.ts"), TWIN);
    const errors = vi.spyOn(console, "error").mockImplementation(() => undefined);
    try {
      expect(run(["--check"], root)).toBe(1);
      expect(run([], root)).toBe(0);
      expect(run(["--check"], root)).toBe(0);
      const path = join(root, OUTPUT_PATH);
      writeFileSync(path, readFileSync(path, "utf8").replace("id: string;", "id: number;"));
      expect(run(["--check"], root)).toBe(1);
      expect(errors).toHaveBeenCalled();
    } finally {
      errors.mockRestore();
    }
  });

  it("the committed file is this snapshot's", () => {
    const root = resolve(import.meta.dirname, "..");
    expect(run(["--check"], root)).toBe(0);
  });
});
