import { execFileSync } from "node:child_process";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { describe, expect, it, vi } from "vitest";
import {
  generate,
  MODULES_DIR,
  OUTPUT_MODULES_DIR,
  OUTPUT_PATH,
  run,
  TWINS_DIR,
  twinKeys,
  twinMatches,
} from "./gen-core-types";

/** Small sharded module snapshots: a query whose output names a ts-rs twin, and two modules' clashing names. */
const DEMO_SNAPSHOT = `${JSON.stringify(
  {
    about: "test",
    module: "demo",
    operations: [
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
    ],
  },
  null,
  2,
)}\n`;

const OTHER_SNAPSHOT = `${JSON.stringify(
  {
    about: "test",
    module: "other",
    operations: [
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

const MODULE_SNAPSHOTS = new Map<string, string>([
  ["demo", DEMO_SNAPSHOT],
  ["other", OTHER_SNAPSHOT],
]);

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

describe("gen-core-types (E01-REQ-05)", () => {
  it("writes per-module files with MODULE_DIGEST and a barrel without CATALOGUE_DIGEST", () => {
    const out = generate(MODULE_SNAPSHOTS, new Map([["DemoVm", TWIN]]));
    const demo = out.modules.get("demo") ?? "";
    const other = out.modules.get("other") ?? "";

    expect(demo).toContain('import type { DemoVm } from "@/lib/ipc/gen/DemoVm";');
    expect(demo).toMatch(/export const MODULE_DIGEST = "[0-9a-f]{64}";/);
    expect(other).toMatch(/export const MODULE_DIGEST = "[0-9a-f]{64}";/);
    expect(demo).toContain(
      '  "demo.get": {\n    kind: "query";\n    effect: "read";\n    input: DemoGetInput;\n    output: DemoVm;\n  };',
    );
    // Two contents claim `GetInput`: the module's prefix tells them apart; one content, one type.
    expect(demo).toContain("export type DemoGetInput = {");
    expect(other).toContain("export type OtherGetInput = {");
    expect(demo).not.toContain("export type GetInput = ");
    expect(other).not.toContain("export type GetInput = ");
    // Equal titled contents share one name owned by the alphabetically first module and imported by
    // the second; untitled schemas (`output: true`) stay scoped to their own module (no cross-import).
    expect(demo.match(/export type FollowInput = /g)).toHaveLength(1);
    expect(other).toContain('import type { FollowInput } from "./demo";');
    expect(other).not.toContain("DemoFollowOutput");
    expect(other).not.toContain("export type FollowInput = ");
    expect(demo).toContain("    input: FollowInput;\n    output: DemoFollowOutput;");
    expect(demo).toContain("export type DemoFollowOutput = unknown;");
    expect(other).toContain("    input: FollowInput;\n    output: OtherFollowOutput;");
    expect(other).toContain("export type OtherFollowOutput = unknown;");
    expect(other).toContain(
      '  "other.get": {\n    kind: "query";\n    effect: "read";\n    input: OtherGetInput;\n    output: OtherGetOutput;',
    );
    expect(other).toContain("export type OtherGetOutput = Record<string, number>;");
    expect(demo).toContain("  id: string;");
    expect(demo).toContain("  limit?: number | null;");
    expect(demo).toContain('  mode?: "fast" | "slow";');
    expect(demo).toContain("  tags?: Array<string>;");
    expect(demo).toContain("  at?: Where;");
    expect(demo).toContain('export type Where = {\n  kind: "here";\n} | string;');
    expect(demo).toContain("   * The id.");

    // Barrel exports CATALOGUE_MODULE_DIGESTS and CoreOperations with NO monolithic CATALOGUE_DIGEST.
    expect(out.barrel).toContain("export const CATALOGUE_MODULE_DIGESTS");
    expect(out.barrel).not.toContain("CATALOGUE_DIGEST");
    expect(out.barrel).not.toMatch(/[0-9a-f]{64}/);
    expect(out.barrel).toContain('export type * from "./modules/demo";');
    expect(out.barrel).toContain('export type * from "./modules/other";');
    expect(out.barrel).toContain("export interface CoreOperations");
    expect(out.barrel).toContain("DemoOperations");
    expect(out.barrel).toContain("OtherOperations");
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

  it("is a pure function of the module snapshots", () => {
    const twins = new Map([["DemoVm", TWIN]]);
    const a = generate(MODULE_SNAPSHOTS, twins);
    const b = generate(MODULE_SNAPSHOTS, twins);
    expect(a.barrel).toBe(b.barrel);
    expect([...a.modules.entries()]).toEqual([...b.modules.entries()]);
    expect(generate(MODULE_SNAPSHOTS, new Map()).modules.get("demo")).toContain(
      "export type DemoVm = {",
    );
  });

  it("--check passes on the generated files and fails on a hand edit or stale module file", () => {
    const root = mkdtempSync(join(tmpdir(), "gen-core-types-"));
    mkdirSync(join(root, MODULES_DIR), { recursive: true });
    mkdirSync(join(root, TWINS_DIR), { recursive: true });
    writeFileSync(join(root, MODULES_DIR, "demo.json"), DEMO_SNAPSHOT);
    writeFileSync(join(root, MODULES_DIR, "other.json"), OTHER_SNAPSHOT);
    writeFileSync(join(root, TWINS_DIR, "DemoVm.ts"), TWIN);
    const errors = vi.spyOn(console, "error").mockImplementation(() => undefined);
    try {
      expect(run(["--check"], root)).toBe(1);
      expect(run([], root)).toBe(0);
      expect(run(["--check"], root)).toBe(0);

      // Hand edit to a module file fails --check.
      const demoPath = join(root, OUTPUT_MODULES_DIR, "demo.ts");
      const origDemo = readFileSync(demoPath, "utf8");
      writeFileSync(demoPath, origDemo.replace("id: string;", "id: number;"));
      expect(run(["--check"], root)).toBe(1);
      expect(errors).toHaveBeenCalled();
      writeFileSync(demoPath, origDemo);
      expect(run(["--check"], root)).toBe(0);

      // Stale extra module file fails --check and is cleaned by regen.
      const stalePath = join(root, OUTPUT_MODULES_DIR, "stale.ts");
      writeFileSync(stalePath, "export const MODULE_DIGEST = '0';\n");
      expect(run(["--check"], root)).toBe(1);
      expect(run([], root)).toBe(0);
      expect(existsSync(stalePath)).toBe(false);
      expect(run(["--check"], root)).toBe(0);

      // Hand edit to barrel fails --check.
      const barrelPath = join(root, OUTPUT_PATH);
      writeFileSync(barrelPath, `${readFileSync(barrelPath, "utf8")}// edit\n`);
      expect(run(["--check"], root)).toBe(1);
    } finally {
      errors.mockRestore();
    }
  });

  /**
   * Strip inherited `GIT_*` variables (such as `GIT_DIR` exported by `git push`
   * hooks in linked worktrees) so throwaway `git init`/`commit` fixtures never
   * mutate the caller's repository.
   */
  function cleanGitEnv(
    ceilingDir: string,
    baseEnv: NodeJS.ProcessEnv = process.env,
  ): Record<string, string> {
    const cleaned: Record<string, string> = {};
    for (const [key, value] of Object.entries(baseEnv)) {
      if (value !== undefined && !key.startsWith("GIT_")) {
        cleaned[key] = value;
      }
    }
    cleaned.GIT_CEILING_DIRECTORIES = ceilingDir;
    cleaned.GIT_CONFIG_GLOBAL = "/dev/null";
    cleaned.GIT_CONFIG_SYSTEM = "/dev/null";
    cleaned.GIT_CONFIG_NOSYSTEM = "1";
    return cleaned;
  }

  it("strips inherited GIT_* variables so git hooks in worktrees never touch the caller repository", () => {
    const base = mkdtempSync(join(tmpdir(), "gen-core-types-git-env-"));
    try {
      const canary = join(base, "canary");
      const scratch = join(base, "scratch");
      mkdirSync(canary);
      mkdirSync(scratch);

      const runGit = (cwd: string, env: Record<string, string>, ...args: string[]) =>
        execFileSync(
          "git",
          [
            "-C",
            cwd,
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            ...args,
          ],
          { encoding: "utf8", env },
        ).trim();

      const safeEnv = cleanGitEnv(base);
      runGit(canary, safeEnv, "init", "-q", "-b", "main");
      writeFileSync(join(canary, "README.md"), "canary\n");
      runGit(canary, safeEnv, "add", ".");
      runGit(canary, safeEnv, "commit", "-q", "-m", "canary initial");
      const canaryHead = runGit(canary, safeEnv, "rev-parse", "HEAD");

      const polluted: NodeJS.ProcessEnv = {
        ...process.env,
        GIT_DIR: join(canary, ".git"),
        GIT_WORK_TREE: canary,
        GIT_INDEX_FILE: join(canary, ".git", "index"),
      };
      const isolatedEnv = cleanGitEnv(base, polluted);
      expect(isolatedEnv.GIT_DIR).toBeUndefined();
      expect(isolatedEnv.GIT_WORK_TREE).toBeUndefined();
      expect(isolatedEnv.GIT_INDEX_FILE).toBeUndefined();

      runGit(scratch, isolatedEnv, "init", "-q", "-b", "main");
      writeFileSync(join(scratch, "probe.txt"), "scratch\n");
      runGit(scratch, isolatedEnv, "add", ".");
      runGit(scratch, isolatedEnv, "commit", "-q", "-m", "base");
      runGit(scratch, isolatedEnv, "checkout", "-q", "-b", "branch-rooms");

      expect(runGit(canary, safeEnv, "config", "--get", "core.bare")).toBe("false");
      expect(runGit(canary, safeEnv, "rev-parse", "HEAD")).toBe(canaryHead);
      expect(runGit(canary, safeEnv, "branch", "--format=%(refname:short)").split("\n")).toEqual([
        "main",
      ]);
    } finally {
      rmSync(base, { recursive: true, force: true });
    }
  });

  it("merges parallel branches editing rooms and companion with zero conflicts (E01-REQ-05)", () => {
    const repo = mkdtempSync(join(tmpdir(), "gen-core-types-merge-"));
    try {
      const gitEnv = cleanGitEnv(tmpdir());
      const git = (...args: string[]) =>
        execFileSync(
          "git",
          [
            "-C",
            repo,
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            ...args,
          ],
          {
            encoding: "utf8",
            env: gitEnv,
          },
        ).trim();

      mkdirSync(join(repo, MODULES_DIR), { recursive: true });
      mkdirSync(join(repo, TWINS_DIR), { recursive: true });

      const realRoot = resolve(import.meta.dirname, "..");
      // Copy all committed module snapshots and ts-rs twins so the merge exercises the full 17-module catalogue.
      const committedModules = readdirSync(join(realRoot, MODULES_DIR))
        .filter((name) => name.endsWith(".json"))
        .sort();
      expect(committedModules.length).toBeGreaterThanOrEqual(17);
      for (const file of committedModules) {
        writeFileSync(
          join(repo, MODULES_DIR, file),
          readFileSync(join(realRoot, MODULES_DIR, file), "utf8"),
        );
      }
      for (const file of readdirSync(join(realRoot, TWINS_DIR)).filter((name) =>
        name.endsWith(".ts"),
      )) {
        writeFileSync(
          join(repo, TWINS_DIR, file),
          readFileSync(join(realRoot, TWINS_DIR, file), "utf8"),
        );
      }

      expect(run([], repo)).toBe(0);
      git("init", "-q", "-b", "main");
      git("add", ".");
      git("commit", "-q", "-m", "base");

      // Branch A: edit an operation in `rooms` and regenerate.
      git("checkout", "-q", "-b", "branch-rooms");
      const roomsPath = join(repo, MODULES_DIR, "rooms.json");
      const roomsDoc = JSON.parse(readFileSync(roomsPath, "utf8")) as {
        module: string;
        operations: { id: string; summary: string; input: unknown; output: unknown }[];
      };
      roomsDoc.operations.push({
        id: "rooms.zz_merge_probe",
        summary: "branch A probe",
        kind: "query",
        effect: "read",
        input: {
          type: "object",
          title: "RoomsMergeProbeInput",
          properties: { room_id: { type: "string" } },
          required: ["room_id"],
        },
        output: {
          type: "object",
          title: "RoomsMergeProbeOutput",
          properties: { ok: { type: "boolean" } },
          required: ["ok"],
        },
      } as never);
      writeFileSync(roomsPath, `${JSON.stringify(roomsDoc, null, 2)}\n`);
      expect(run([], repo)).toBe(0);
      const branchAFiles = git("diff", "--name-only").split("\n").filter(Boolean).sort();
      expect(branchAFiles).toEqual([
        "catalogue/modules/rooms.json",
        "src/lib/core/gen/modules/rooms.ts",
      ]);
      git("add", ".");
      git("commit", "-q", "-m", "edit rooms");

      // Branch B (from main): edit an operation in `companion` and regenerate.
      git("checkout", "-q", "-b", "branch-companion", "main");
      const companionPath = join(repo, MODULES_DIR, "companion.json");
      const companionDoc = JSON.parse(readFileSync(companionPath, "utf8")) as {
        module: string;
        operations: { id: string; summary: string; input: unknown; output: unknown }[];
      };
      companionDoc.operations.push({
        id: "companion.zz_merge_probe",
        summary: "branch B probe",
        kind: "query",
        effect: "read",
        input: {
          type: "object",
          title: "CompanionMergeProbeInput",
          properties: { thread_id: { type: "string" } },
          required: ["thread_id"],
        },
        output: {
          type: "object",
          title: "CompanionMergeProbeOutput",
          properties: { ok: { type: "boolean" } },
          required: ["ok"],
        },
      } as never);
      writeFileSync(companionPath, `${JSON.stringify(companionDoc, null, 2)}\n`);
      expect(run([], repo)).toBe(0);
      const branchBFiles = git("diff", "--name-only").split("\n").filter(Boolean).sort();
      expect(branchBFiles).toEqual([
        "catalogue/modules/companion.json",
        "src/lib/core/gen/modules/companion.ts",
      ]);
      git("add", ".");
      git("commit", "-q", "-m", "edit companion");

      // Merge Branch A into Branch B: strictly disjoint files, zero conflicts, --check green!
      git("merge", "--no-edit", "branch-rooms");
      expect(git("status", "--porcelain")).toBe("");
      expect(run(["--check"], repo)).toBe(0);
    } finally {
      rmSync(repo, { recursive: true, force: true });
    }
  });

  it("the committed files are this snapshot's", () => {
    const root = resolve(import.meta.dirname, "..");
    expect(run(["--check"], root)).toBe(0);
  });
});
