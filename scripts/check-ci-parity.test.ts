/**
 * CI-parity guard and hook-installer verification (E02-REQ-05, E02-REQ-06).
 *
 * Enforces that:
 * 1. Every `check:*` script in `package.json` outside an explicit documented allowlist is wired
 *    into BOTH `bun run check` and `.github/workflows/*.yml` (directly, via
 *    `scripts/check-crate-graph.sh`, or via `scripts/check-module-edges.py --all`).
 * 2. Every guard self-test (`scripts/*-test.py` and `scripts/check-*.test.ts`) is executed in CI.
 * 3. `scripts/install-hooks.sh` (wired as `package.json` `"prepare"`) respects an existing
 *    `core.hooksPath`, exits 0 with a two-line note, and writes nothing to that directory.
 */
import { spawnSync } from "node:child_process";
import {
  chmodSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { afterAll, afterEach, beforeAll, describe, expect, it } from "vitest";

const REPO_ROOT = path.resolve(import.meta.dirname, "..");

interface AllowlistEntry {
  readonly reason: string;
  /** Commands/substrings that must still appear in non-comment workflow lines. */
  readonly requiredInWorkflows?: readonly string[];
}

interface WorkflowSource {
  readonly name: string;
  readonly content: string;
}

interface CiParityInput {
  readonly packageJsonText: string;
  readonly workflows: readonly WorkflowSource[];
  readonly crateGraphScript: string;
  readonly vitestConfigText: string;
  readonly boundaryRules: readonly string[];
  readonly pythonSelfTests: readonly string[];
  readonly tsSelfTests: readonly string[];
  readonly allowlist?: Readonly<Record<string, AllowlistEntry>>;
}

interface CiParityResult {
  readonly checkScripts: readonly string[];
  readonly allowlisted: readonly string[];
  readonly problems: readonly string[];
}

const DEFAULT_ALLOWLIST: Readonly<Record<string, AllowlistEntry>> = {
  "check:all": {
    reason:
      "Local pre-flight aggregate that chains `bun run check`, `check:rust`, `test:rust`, `bindings:verify`, and `check:licenses`; CI splits these into parallel jobs.",
  },
  "check:rust": {
    reason:
      "Local combined rustfmt + clippy shortcut; CI runs `cargo fmt --check` and `cargo clippy` directly in dedicated Rust jobs.",
    requiredInWorkflows: ["cargo fmt --check", "cargo clippy"],
  },
  "check:rust:macos": {
    reason: "Local macOS developer convenience wrapper mirroring the macOS Rust CI job.",
  },
  "check:syncular:live": {
    reason: "Explicit live-database schema drift tool requiring a running backend.",
  },
  "check:advisories": {
    reason:
      "Networked cargo-deny security advisory audit run on a daily schedule and lockfile changes in `.github/workflows/advisories.yml`.",
    requiredInWorkflows: ["scripts/check-advisories.sh"],
  },
};

function escapeRegExp(text: string): string {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

/** Strips full-line comments (`# ...`) so commented-out commands never satisfy parity. */
function stripHashComments(content: string): string {
  return content
    .split(/\r?\n/)
    .filter((line) => !/^\s*#/.test(line))
    .join("\n");
}

/** True when `bun run <scriptName>` appears with exact token boundaries. */
function invokesBunScript(activeContent: string, scriptName: string): boolean {
  const pattern = new RegExp(
    `(?:^|[\\s"'\`;|&()])bun\\s+run\\s+${escapeRegExp(scriptName)}(?=$|[\\s"'\`;|&()])`,
    "m",
  );
  return pattern.test(activeContent);
}

function parseScripts(packageJsonText: string): Record<string, string> {
  const parsed: unknown = JSON.parse(packageJsonText);
  if (typeof parsed !== "object" || parsed === null || !("scripts" in parsed)) {
    throw new Error("package.json is missing a scripts object");
  }
  const raw = Reflect.get(parsed, "scripts");
  if (typeof raw !== "object" || raw === null || Array.isArray(raw)) {
    throw new Error("package.json scripts is not an object");
  }
  const out: Record<string, string> = {};
  for (const [k, v] of Object.entries(raw)) {
    if (typeof v === "string") {
      out[k] = v;
    }
  }
  return out;
}

const SINGLE_RULE_RE = /^\s*python3\s+scripts\/check-module-edges\.py\s+--rule\s+([a-z0-9-]+)\s*$/;
const MODULE_EDGES_ONLY_RE = /^\s*python3\s+scripts\/check-module-edges\.py\s*$/;
const MODULE_EDGES_ALL_RE =
  /\bpython3\s+scripts\/check-module-edges\.py\s+--all(?=$|[\s"'`;|&()])/m;
const CRATE_GRAPH_SH_RE = /\bscripts\/check-crate-graph\.sh(?=$|[\s"'`;|&()])/m;

interface CoverageSet {
  readonly scripts: Set<string>;
  readonly commands: string[];
  readonly runsAllCrateBoundaries: boolean;
}

/** Expand all transitively invoked scripts and shell bodies starting from `initialTexts`. */
function expandCoverage(
  initialTexts: readonly string[],
  allScripts: Readonly<Record<string, string>>,
  activeCrateGraphScript: string,
): CoverageSet {
  const texts = [...initialTexts];
  if (texts.some((t) => CRATE_GRAPH_SH_RE.test(t))) {
    texts.push(activeCrateGraphScript);
  }

  const invoked = new Set<string>();
  const scriptNames = Object.keys(allScripts);
  const queue: string[] = [...texts];

  while (queue.length > 0) {
    const body = queue.pop();
    if (body === undefined) continue;
    for (const name of scriptNames) {
      if (!invoked.has(name) && invokesBunScript(body, name)) {
        invoked.add(name);
        const targetBody = allScripts[name];
        if (targetBody !== undefined) {
          queue.push(targetBody);
          texts.push(targetBody);
          if (CRATE_GRAPH_SH_RE.test(targetBody)) {
            queue.push(activeCrateGraphScript);
            texts.push(activeCrateGraphScript);
          }
        }
      }
    }
  }

  const runsAllCrateBoundaries = texts.some((t) => MODULE_EDGES_ALL_RE.test(t));
  return { scripts: invoked, commands: texts, runsAllCrateBoundaries };
}

function isScriptCovered(
  scriptName: string,
  scriptBody: string,
  coverage: CoverageSet,
  boundaryRuleSet: ReadonlySet<string>,
): { covered: boolean; badRule?: string } {
  if (coverage.scripts.has(scriptName)) {
    return { covered: true };
  }
  if (coverage.runsAllCrateBoundaries) {
    if (MODULE_EDGES_ONLY_RE.test(scriptBody)) {
      return { covered: true };
    }
    const ruleMatch = SINGLE_RULE_RE.exec(scriptBody);
    if (ruleMatch !== null) {
      const ruleName = ruleMatch[1];
      if (ruleName !== undefined && boundaryRuleSet.has(ruleName)) {
        return { covered: true };
      }
      return { covered: false, badRule: ruleName };
    }
  }
  return { covered: false };
}

/**
 * True when a non-comment GitHub Actions workflow runs on every pull request (unfiltered
 * `pull_request` trigger — not tag-only `release.yml`, manual `workflow_dispatch`, or a
 * path-filtered `pull_request.paths` workflow).
 */
function isPrTriggeredWorkflow(activeYaml: string): boolean {
  const lines = activeYaml.split(/\r?\n/);
  for (let i = 0; i < lines.length; i += 1) {
    const onMatch = /^on:\s*(.*)$/.exec(lines[i] ?? "");
    if (onMatch === null) continue;
    const inline = (onMatch[1] ?? "").trim();
    if (inline.length > 0) {
      if (inline === "pull_request") return true;
      if (inline.startsWith("[") && inline.endsWith("]")) {
        const events = inline
          .slice(1, -1)
          .split(",")
          .map((item) => item.trim());
        return events.includes("pull_request");
      }
      return false;
    }

    // Collect top-level indented block under `on:`.
    let blockIndent: number | null = null;
    for (let j = i + 1; j < lines.length; j += 1) {
      const line = lines[j] ?? "";
      if (line.trim().length === 0) continue;
      const indent = line.length - line.trimStart().length;
      if (indent === 0) break;
      if (blockIndent === null) {
        blockIndent = indent;
      }
      if (indent !== blockIndent) continue;
      if (/^pull_request\s*:/.test(line.trim())) {
        // Check if this `pull_request:` trigger has nested `paths:` / `paths-ignore:` filters.
        for (let k = j + 1; k < lines.length; k += 1) {
          const sub = lines[k] ?? "";
          if (sub.trim().length === 0) continue;
          const subIndent = sub.length - sub.trimStart().length;
          if (subIndent <= blockIndent) break;
          if (/^paths(?:-ignore)?\s*:/.test(sub.trim())) {
            return false;
          }
        }
        return true;
      }
    }
    return false;
  }
  return false;
}

function evaluateCiParity(input: CiParityInput): CiParityResult {
  const allowlist = input.allowlist ?? DEFAULT_ALLOWLIST;
  const scripts = parseScripts(input.packageJsonText);
  const checkScripts = Object.keys(scripts)
    .filter((name) => name.startsWith("check:"))
    .sort();
  const problems: string[] = [];

  if (checkScripts.length === 0) {
    problems.push("package.json defines no check:* scripts");
  }
  if (input.workflows.length === 0) {
    problems.push("no .github/workflows/*.yml files were found");
  }

  const checkAggregate = scripts.check;
  if (checkAggregate === undefined) {
    problems.push('package.json is missing the aggregate "check" script');
  }

  const activeWorkflows = input.workflows.map((wf) => ({
    name: wf.name,
    active: stripHashComments(wf.content),
  }));
  const prWorkflows = activeWorkflows.filter((wf) => isPrTriggeredWorkflow(wf.active));
  if (input.workflows.length > 0 && prWorkflows.length === 0) {
    problems.push("no PR-triggered .github/workflows/*.yml file was found");
  }
  const activeCrateGraph = stripHashComments(input.crateGraphScript);
  const boundaryRuleSet = new Set(input.boundaryRules);

  const ciCoverage = expandCoverage(
    prWorkflows.map((wf) => wf.active),
    scripts,
    activeCrateGraph,
  );
  const localCoverage = expandCoverage(
    checkAggregate !== undefined ? [checkAggregate] : [],
    scripts,
    activeCrateGraph,
  );

  const checkSet = new Set(checkScripts);
  for (const [name, entry] of Object.entries(allowlist)) {
    if (!checkSet.has(name)) {
      problems.push(`allowlist names "${name}", which is not a check:* script in package.json`);
      continue;
    }
    if (entry.reason.trim().length === 0) {
      problems.push(`allowlist entry "${name}" must provide a non-empty reason`);
    }
  }

  const allowlisted: string[] = [];
  for (const scriptName of checkScripts) {
    const body = scripts[scriptName] ?? "";
    const inCi = isScriptCovered(scriptName, body, ciCoverage, boundaryRuleSet);
    const inLocal = isScriptCovered(scriptName, body, localCoverage, boundaryRuleSet);
    const allowed = allowlist[scriptName];

    if (inCi.badRule !== undefined || inLocal.badRule !== undefined) {
      const bad = inCi.badRule ?? inLocal.badRule;
      problems.push(
        `"${scriptName}" references unknown check-module-edges.py rule "${bad}" (not in --list-rules)`,
      );
      continue;
    }

    if (allowed !== undefined) {
      if (inCi.covered && inLocal.covered) {
        problems.push(
          `"${scriptName}" is wired into both "check" and PR CI workflows; remove its stale allowlist entry`,
        );
        continue;
      }
      allowlisted.push(scriptName);
      for (const needle of allowed.requiredInWorkflows ?? []) {
        const present = activeWorkflows.some((wf) => wf.active.includes(needle));
        if (!present) {
          problems.push(
            `allowlisted "${scriptName}" expects "${needle}" in .github/workflows/*.yml, but none contains it`,
          );
        }
      }
      continue;
    }

    if (!inLocal.covered) {
      problems.push(
        `"${scriptName}" is not wired into "check" in package.json and is not allowlisted`,
      );
    }
    if (!inCi.covered) {
      problems.push(
        `"${scriptName}" is not wired into a PR-triggered .github/workflows/*.yml and is not allowlisted`,
      );
    }
  }

  // Every Python guard self-test (`scripts/*-test.py`) must be referenced by a PR-triggered CI
  // workflow (directly, via `scripts/check-crate-graph.sh`, or inside a CI-wired `check:*` script).
  const ciCommandCorpus = ciCoverage.commands.join("\n");
  for (const pyTest of input.pythonSelfTests) {
    const pattern = new RegExp(`(?:^|[\\s"'\`/])${escapeRegExp(pyTest)}(?=$|[\\s"'\`;|&()])`, "m");
    if (!pattern.test(ciCommandCorpus)) {
      problems.push(
        `guard self-test "${pyTest}" is not referenced by any PR CI-wired check or workflow`,
      );
    }
  }

  // Every TypeScript guard self-test (`scripts/check-*.test.ts`) runs via `bun run test`
  // (`vitest.config.ts` includes `"scripts/**/*.test.ts"`).
  if (input.tsSelfTests.length > 0) {
    const vitestIncludesScripts = input.vitestConfigText.includes('"scripts/**/*.test.ts"');
    if (!vitestIncludesScripts) {
      problems.push(
        'vitest.config.ts does not include "scripts/**/*.test.ts" for guard self-tests',
      );
    }
    if (!ciCoverage.scripts.has("test")) {
      problems.push(
        '"bun run test" is not wired into a PR-triggered .github/workflows/*.yml to run scripts/check-*.test.ts',
      );
    }
    if (!localCoverage.scripts.has("test")) {
      problems.push(
        '"bun run test" is not wired into "check" in package.json to run scripts/check-*.test.ts',
      );
    }
  }

  return { checkScripts, allowlisted, problems };
}

function listBoundaryRules(root: string): string[] {
  const run = spawnSync(
    "python3",
    [path.join(root, "scripts/check-module-edges.py"), "--list-rules"],
    {
      cwd: root,
      encoding: "utf8",
    },
  );
  if (run.status !== 0) {
    throw new Error(`check-module-edges.py --list-rules failed: ${run.stderr}`);
  }
  return run.stdout
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0);
}

function loadRepoCiParity(root = REPO_ROOT): CiParityResult {
  const packageJsonText = readFileSync(path.join(root, "package.json"), "utf8");
  const workflowsDir = path.join(root, ".github/workflows");
  const workflows: WorkflowSource[] = readdirSync(workflowsDir)
    .filter((name) => name.endsWith(".yml") || name.endsWith(".yaml"))
    .sort()
    .map((name) => ({
      name,
      content: readFileSync(path.join(workflowsDir, name), "utf8"),
    }));
  const crateGraphScript = readFileSync(path.join(root, "scripts/check-crate-graph.sh"), "utf8");
  const vitestConfigText = readFileSync(path.join(root, "vitest.config.ts"), "utf8");
  const scriptsEntries = readdirSync(path.join(root, "scripts")).sort();
  const pythonSelfTests = scriptsEntries
    .filter((name) => name.endsWith("-test.py"))
    .map((name) => `scripts/${name}`);
  const tsSelfTests = scriptsEntries
    .filter((name) => name.startsWith("check-") && name.endsWith(".test.ts"))
    .map((name) => `scripts/${name}`);
  const boundaryRules = listBoundaryRules(root);

  return evaluateCiParity({
    packageJsonText,
    workflows,
    crateGraphScript,
    vitestConfigText,
    boundaryRules,
    pythonSelfTests,
    tsSelfTests,
  });
}

describe("CI parity for check:* scripts and guard self-tests (E02-REQ-05)", () => {
  it("passes on this repository with zero orphaned check:* scripts or guard self-tests", () => {
    const result = loadRepoCiParity();
    expect(result.problems).toEqual([]);
    expect(result.checkScripts.length).toBeGreaterThanOrEqual(45);
    expect(result.allowlisted).toEqual([
      "check:advisories",
      "check:all",
      "check:rust",
      "check:rust:macos",
      "check:syncular:live",
    ]);
  });

  it("fails naming check:foo when added to package.json without wiring ci.yml", () => {
    const result = evaluateCiParity({
      packageJsonText: JSON.stringify({
        scripts: {
          test: "vitest run",
          check: "bun run test && bun run check:foo",
          "check:foo": "python3 scripts/check-foo.py",
        },
      }),
      workflows: [
        { name: "ci.yml", content: "on:\n  pull_request:\nsteps:\n  - run: bun run test\n" },
      ],
      crateGraphScript: "",
      vitestConfigText: 'include: ["scripts/**/*.test.ts"]',
      boundaryRules: [],
      pythonSelfTests: [],
      tsSelfTests: ["scripts/check-ci-parity.test.ts"],
      allowlist: {},
    });
    expect(result.problems).toEqual([
      '"check:foo" is not wired into a PR-triggered .github/workflows/*.yml and is not allowlisted',
    ]);
  });

  it("fails naming check:foo when wired into ci.yml but missing from bun run check", () => {
    const result = evaluateCiParity({
      packageJsonText: JSON.stringify({
        scripts: {
          test: "vitest run",
          check: "bun run test",
          "check:foo": "python3 scripts/check-foo.py",
        },
      }),
      workflows: [
        {
          name: "ci.yml",
          content:
            "on:\n  pull_request:\nsteps:\n  - run: bun run test\n  - run: bun run check:foo\n",
        },
      ],
      crateGraphScript: "",
      vitestConfigText: 'include: ["scripts/**/*.test.ts"]',
      boundaryRules: [],
      pythonSelfTests: [],
      tsSelfTests: [],
      allowlist: {},
    });
    expect(result.problems).toEqual([
      '"check:foo" is not wired into "check" in package.json and is not allowlisted',
    ]);
  });

  it("rejects scripts wired only into non-PR or path-filtered workflows", () => {
    const result = evaluateCiParity({
      packageJsonText: JSON.stringify({
        scripts: {
          test: "vitest run",
          check: "bun run test && bun run check:release-only && bun run check:path-only",
          "check:release-only": "python3 scripts/check-release-only.py",
          "check:path-only": "python3 scripts/check-path-only.py",
        },
      }),
      workflows: [
        { name: "ci.yml", content: "on:\n  pull_request:\nsteps:\n  - run: bun run test\n" },
        {
          name: "release.yml",
          content:
            'on:\n  push:\n    tags:\n      - "v*"\nsteps:\n  - run: bun run check:release-only\n',
        },
        {
          name: "filtered.yml",
          content:
            "on:\n  pull_request:\n    paths:\n      - Cargo.lock\nsteps:\n  - run: bun run check:path-only\n",
        },
      ],
      crateGraphScript: "",
      vitestConfigText: 'include: ["scripts/**/*.test.ts"]',
      boundaryRules: [],
      pythonSelfTests: [],
      tsSelfTests: [],
      allowlist: {},
    });
    expect(result.problems).toEqual([
      '"check:path-only" is not wired into a PR-triggered .github/workflows/*.yml and is not allowlisted',
      '"check:release-only" is not wired into a PR-triggered .github/workflows/*.yml and is not allowlisted',
    ]);
  });

  it("ignores commented-out workflow steps and prefix lookalikes", () => {
    const result = evaluateCiParity({
      packageJsonText: JSON.stringify({
        scripts: {
          test: "vitest run",
          check: "bun run test && bun run check:foo && bun run check:foobar",
          "check:foo": "python3 scripts/check-foo.py",
          "check:foobar": "python3 scripts/check-foobar.py",
        },
      }),
      workflows: [
        {
          name: "ci.yml",
          content: [
            "on:",
            "  pull_request:",
            "steps:",
            "  - run: bun run test",
            "  # - run: bun run check:foo",
            "  - run: bun run check:foobar",
          ].join("\n"),
        },
      ],
      crateGraphScript: "",
      vitestConfigText: 'include: ["scripts/**/*.test.ts"]',
      boundaryRules: [],
      pythonSelfTests: [],
      tsSelfTests: [],
      allowlist: {},
    });
    expect(result.problems).toEqual([
      '"check:foo" is not wired into a PR-triggered .github/workflows/*.yml and is not allowlisted',
    ]);
  });

  it("verifies consolidated --rule scripts against --all and rejects undeclared rules", () => {
    const pkg = JSON.stringify({
      scripts: {
        test: "vitest run",
        "check:crate-boundaries": "python3 scripts/check-module-edges.py --all",
        "check:module-edges": "python3 scripts/check-module-edges.py",
        "check:paths-pure": "python3 scripts/check-module-edges.py --rule paths-pure",
        "check:ghost-rule": "python3 scripts/check-module-edges.py --rule ghost-rule",
        check: "bun run test && bun run check:crate-boundaries",
      },
    });
    const result = evaluateCiParity({
      packageJsonText: pkg,
      workflows: [
        {
          name: "ci.yml",
          content:
            "on:\n  pull_request:\nsteps:\n  - run: bun run test\n  - run: bash scripts/check-crate-graph.sh\n",
        },
      ],
      crateGraphScript: "bun run check:crate-boundaries\n",
      vitestConfigText: 'include: ["scripts/**/*.test.ts"]',
      boundaryRules: ["paths-pure"],
      pythonSelfTests: [],
      tsSelfTests: [],
      allowlist: {},
    });
    expect(result.problems).toEqual([
      '"check:ghost-rule" references unknown check-module-edges.py rule "ghost-rule" (not in --list-rules)',
    ]);
  });

  it("rejects unreferenced guard self-tests and missing vitest scripts glob", () => {
    const result = evaluateCiParity({
      packageJsonText: JSON.stringify({
        scripts: {
          test: "vitest run",
          check: "bun run test && bun run check:ok",
          "check:ok": "python3 scripts/check-ok.py",
        },
      }),
      workflows: [
        {
          name: "ci.yml",
          content:
            "on:\n  pull_request:\nsteps:\n  - run: bun run test\n  - run: bun run check:ok\n",
        },
      ],
      crateGraphScript: "",
      vitestConfigText: 'include: ["src/**/*.test.ts"]',
      boundaryRules: [],
      pythonSelfTests: ["scripts/check-orphan-test.py"],
      tsSelfTests: ["scripts/check-ci-parity.test.ts"],
      allowlist: {},
    });
    expect(result.problems).toEqual([
      'guard self-test "scripts/check-orphan-test.py" is not referenced by any PR CI-wired check or workflow',
      'vitest.config.ts does not include "scripts/**/*.test.ts" for guard self-tests',
    ]);
  });

  it("fails naming consolidated --rule scripts when --all is dropped from check-crate-graph.sh", () => {
    const result = evaluateCiParity({
      packageJsonText: JSON.stringify({
        scripts: {
          test: "vitest run",
          "check:crate-boundaries": "python3 scripts/check-module-edges.py --all",
          "check:module-edges": "python3 scripts/check-module-edges.py",
          "check:paths-pure": "python3 scripts/check-module-edges.py --rule paths-pure",
          check: "bun run test && bun run check:crate-boundaries",
        },
      }),
      workflows: [
        {
          name: "ci.yml",
          content:
            "on:\n  pull_request:\nsteps:\n  - run: bun run test\n  - run: bash scripts/check-crate-graph.sh\n",
        },
      ],
      crateGraphScript: "# check:crate-boundaries accidentally removed\n",
      vitestConfigText: 'include: ["scripts/**/*.test.ts"]',
      boundaryRules: ["paths-pure"],
      pythonSelfTests: [],
      tsSelfTests: [],
      allowlist: {},
    });
    expect(result.problems).toEqual([
      '"check:crate-boundaries" is not wired into a PR-triggered .github/workflows/*.yml and is not allowlisted',
      '"check:module-edges" is not wired into a PR-triggered .github/workflows/*.yml and is not allowlisted',
      '"check:paths-pure" is not wired into a PR-triggered .github/workflows/*.yml and is not allowlisted',
    ]);
  });

  it("rejects stale, unknown, empty-reason, or missing-command allowlist entries", () => {
    const result = evaluateCiParity({
      packageJsonText: JSON.stringify({
        scripts: {
          test: "vitest run",
          check: "bun run test && bun run check:wired",
          "check:wired": "bun scripts/check-wired.ts",
          "check:special": "bash scripts/check-special.sh",
        },
      }),
      workflows: [
        {
          name: "ci.yml",
          content:
            "on:\n  pull_request:\nsteps:\n  - run: bun run test\n  - run: bun run check:wired\n",
        },
      ],
      crateGraphScript: "",
      vitestConfigText: 'include: ["scripts/**/*.test.ts"]',
      boundaryRules: [],
      pythonSelfTests: [],
      tsSelfTests: [],
      allowlist: {
        "check:wired": { reason: "stale" },
        "check:special": { reason: "  ", requiredInWorkflows: ["scripts/check-special.sh"] },
        "check:missing": { reason: "does not exist" },
      },
    });
    expect(result.problems).toContain(
      'allowlist names "check:missing", which is not a check:* script in package.json',
    );
    expect(result.problems).toContain(
      'allowlist entry "check:special" must provide a non-empty reason',
    );
    expect(result.problems).toContain(
      '"check:wired" is wired into both "check" and PR CI workflows; remove its stale allowlist entry',
    );
    expect(result.problems).toContain(
      'allowlisted "check:special" expects "scripts/check-special.sh" in .github/workflows/*.yml, but none contains it',
    );
  });
});

describe("scripts/install-hooks.sh (E02-REQ-06)", () => {
  const tempDirs: string[] = [];
  const hookEnvironment = new Map<string, string>();

  beforeAll(() => {
    for (const [name, value] of Object.entries(process.env)) {
      if (name.startsWith("GIT_") && value !== undefined) {
        hookEnvironment.set(name, value);
        delete process.env[name];
      }
    }
  });

  afterAll(() => {
    for (const [name, value] of hookEnvironment) {
      process.env[name] = value;
    }
  });

  afterEach(() => {
    for (const dir of tempDirs.splice(0)) {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  function makeTempRepo(): { repoDir: string; hooksDir: string } {
    const base = mkdtempSync(path.join(tmpdir(), "keeper-install-hooks-"));
    tempDirs.push(base);
    const repoDir = path.join(base, "repo");
    const hooksDir = path.join(base, "shared-hooks");
    mkdirSync(repoDir);
    mkdirSync(hooksDir);
    const init = spawnSync("git", ["init", "-q"], { cwd: repoDir, encoding: "utf8" });
    expect(init.status).toBe(0);
    return { repoDir, hooksDir };
  }

  it('wires package.json "prepare" to "bash scripts/install-hooks.sh"', () => {
    const pkg = JSON.parse(readFileSync(path.join(REPO_ROOT, "package.json"), "utf8")) as {
      scripts?: Record<string, string>;
    };
    expect(pkg.scripts?.prepare).toBe("bash scripts/install-hooks.sh");
  });

  it("exits 0 with two-line note and writes nothing when core.hooksPath is passed via git -c", () => {
    const { repoDir, hooksDir } = makeTempRepo();
    const scriptPath = path.join(REPO_ROOT, "scripts/install-hooks.sh");
    const run = spawnSync(
      "git",
      [
        "-c",
        `core.hooksPath=${hooksDir}`,
        "-c",
        `alias.run-prepare=!bash "${scriptPath}"`,
        "run-prepare",
      ],
      { cwd: repoDir, encoding: "utf8" },
    );

    expect(run.status).toBe(0);
    const lines = run.stdout.trim().split(/\r?\n/);
    expect(lines).toEqual([
      `note: core.hooksPath is set to ${hooksDir}; lefthook hooks were not installed.`,
      "note: run 'bun run check' before pushing — CI runs it on every pull request.",
    ]);
    expect(readdirSync(hooksDir)).toEqual([]);
  });

  it("exits 0 with two-line note and writes nothing when core.hooksPath is set in git config", () => {
    const { repoDir, hooksDir } = makeTempRepo();
    const setCfg = spawnSync("git", ["config", "core.hooksPath", hooksDir], {
      cwd: repoDir,
      encoding: "utf8",
    });
    expect(setCfg.status).toBe(0);

    const scriptPath = path.join(REPO_ROOT, "scripts/install-hooks.sh");
    const run = spawnSync("bash", [scriptPath], { cwd: repoDir, encoding: "utf8" });

    expect(run.status).toBe(0);
    const lines = run.stdout.trim().split(/\r?\n/);
    expect(lines).toEqual([
      `note: core.hooksPath is set to ${hooksDir}; lefthook hooks were not installed.`,
      "note: run 'bun run check' before pushing — CI runs it on every pull request.",
    ]);
    expect(readdirSync(hooksDir)).toEqual([]);
  });

  it("exits 0 cleanly without invoking lefthook in a non-git directory", () => {
    const base = mkdtempSync(path.join(tmpdir(), "keeper-install-hooks-nongit-"));
    tempDirs.push(base);
    const nonGitDir = path.join(base, "tarball");
    const fakeBin = path.join(base, "bin");
    mkdirSync(nonGitDir);
    mkdirSync(fakeBin);
    // Sentinel `lefthook` binary on PATH that fails if invoked.
    const fakeLefthook = path.join(fakeBin, "lefthook");
    writeFileSync(fakeLefthook, "#!/usr/bin/env bash\necho should-not-run >&2\nexit 99\n");
    chmodSync(fakeLefthook, 0o755);

    const scriptPath = path.join(REPO_ROOT, "scripts/install-hooks.sh");
    const run = spawnSync("bash", [scriptPath], {
      cwd: nonGitDir,
      encoding: "utf8",
      env: {
        ...process.env,
        HOME: base,
        GIT_CONFIG_NOSYSTEM: "1",
        PATH: `${fakeBin}:${process.env.PATH ?? ""}`,
      },
    });

    expect(run.status).toBe(0);
    expect(run.stdout).toBe("");
    expect(run.stderr).toBe("");
  });
});
