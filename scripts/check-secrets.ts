#!/usr/bin/env bun
/**
 * keeper's secret scan (E04-REQ-15): no private key and no Matrix access token enters the
 * repository. The keeper web extension's signing key lives in 1Password only (`op run`), so a PEM
 * private key anywhere in the tree is a leak.
 *
 * - `bun run check:secrets --staged` reads the lines a commit adds (`git diff --cached -U0`); the
 *   pre-commit hook runs it.
 * - `bun run check:secrets` reads every tracked file (`git grep`).
 *
 * Refused: a PEM private-key header (`RSA`, `EC`, `OPENSSH`, `DSA`, `ENCRYPTED` or a bare PKCS#8
 * `PRIVATE KEY`) and a Matrix access token (`syt_…`), in any letter case. It names files only and
 * never prints a matched line. A few tracked files hold fake values that redaction tests need;
 * {@link FIXTURES} pins each such line by the SHA-256 of its trimmed text, so any other matching
 * line there — a changed one or a new one — still fails. Tests build their headers at run time, so
 * this scanner never matches its own tests.
 */
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import path from "node:path";

const DASHES = "-".repeat(5);

/**
 * What is refused, as an extended regular expression `git grep -E` and JavaScript both read; both
 * match it ignoring case (`git grep -i`, the `i` flag).
 */
export const SECRET_PATTERN = [
  `${DASHES}BEGIN ((RSA|EC|OPENSSH|DSA|ENCRYPTED) )?PRIVATE KEY${DASHES}`,
  "syt_[A-Za-z0-9_-]{20,}",
].join("|");

const SECRET = new RegExp(SECRET_PATTERN, "i");

/** A pinned fixture file: the SHA-256 (hex) of each allowed matching line's trimmed text. */
export interface Fixture {
  lines: readonly string[];
  why: string;
}

/**
 * Tracked files that hold fake secrets on purpose, each allowed line pinned by its hash. A file
 * added here says why.
 */
export const FIXTURES: Readonly<Record<string, Fixture>> = {
  "src-tauri/crates/keeper-core/src/agents/redact.rs": {
    lines: [
      "2e006af7974db488a61caac8f278d8ee95e18793d8fd34469c246f478c05472a",
      "a2ccf55e41550655671b605b5f64bbb7e9af67a5d7d14d77470d74df5608186a",
      "697a6d7ea11db51f49d7f016ae012fa56513f9a64a35e9167c9d239f55c0e73d",
    ],
    why: "the redactor's own tests: a truncated OPENSSH and RSA header and a fake Matrix token",
  },
  "src-tauri/crates/keeper-core/tests/integration_core/android_secret_store.rs": {
    lines: ["9e629ca4a85f18a79ae46e1394cc856bf84440ec2c6990de5c25244e28da48bf"],
    why: "a fake Matrix token the Android secret store round-trips",
  },
  "syncular/settings.vectors.json": {
    lines: [
      "777aff29a508b633624815f47ab67566944321355297879f5b17f9398fb4d569",
      "e8c548b403003e5e3dff8a1925aa6c4497f8f054c2ca479dad949276850c608f",
    ],
    why: "the settings contract's credential-shape vectors: a truncated RSA header and a fake token",
  },
};

/** The hash a fixture line is pinned by: SHA-256 (hex) of its trimmed text. */
export function lineHash(line: string): string {
  return createHash("sha256").update(line.trim()).digest("hex");
}

/**
 * A git command in `cwd`, in this process's environment. It keeps a hook's `GIT_*` variables on
 * purpose: in a pre-commit hook `GIT_INDEX_FILE` may name the temporary index of a partial commit
 * (`git commit -a`, `git commit <paths>`), which is what `--staged` must read.
 */
function git(cwd: string, args: string[]): { status: number; stdout: string } {
  const run = spawnSync("git", args, { cwd, encoding: "utf8", maxBuffer: 512 * 1024 * 1024 });
  if (run.error !== undefined) {
    throw run.error;
  }
  return { status: run.status ?? 1, stdout: run.stdout };
}

/** The files among `found` (file and matching line) holding a line their fixture does not pin. */
function leaksOf(found: Iterable<[string, string]>, fixtures: Readonly<Record<string, Fixture>>) {
  const leaks = new Set<string>();
  for (const [file, line] of found) {
    if (!(fixtures[file]?.lines ?? []).includes(lineHash(line))) {
      leaks.add(file);
    }
  }
  return [...leaks].sort();
}

/** The tracked files that hold a secret. */
export function scanTree(
  cwd: string,
  fixtures: Readonly<Record<string, Fixture>> = FIXTURES,
): string[] {
  // `-z`: `file\0line number\0text` per matching line.
  const run = git(cwd, ["grep", "-I", "-i", "-n", "-z", "-E", "-e", SECRET_PATTERN]);
  // 1: nothing matched.
  if (run.status > 1) {
    throw new Error("git grep failed");
  }
  const found: [string, string][] = [];
  for (const entry of run.stdout.split("\n")) {
    const [file, , ...text] = entry.split("\0");
    if (file !== undefined && file !== "") {
      found.push([file, text.join("\0")]);
    }
  }
  return leaksOf(found, fixtures);
}

/** The files whose staged additions hold a secret. */
export function scanStaged(
  cwd: string,
  fixtures: Readonly<Record<string, Fixture>> = FIXTURES,
): string[] {
  const run = git(cwd, [
    "-c",
    "core.quotepath=false",
    "diff",
    "--cached",
    "-U0",
    "--no-color",
    "--no-ext-diff",
    "--no-prefix",
  ]);
  if (run.status !== 0) {
    throw new Error("git diff failed");
  }
  const added: [string, string][] = [];
  let file: string | null = null;
  // Between `diff --git` and the first `@@` a `+++ ` line names the file; inside a hunk it is an
  // added line that begins with `++`.
  let inHeader = false;
  for (const line of run.stdout.split("\n")) {
    if (line.startsWith("diff --git ")) {
      inHeader = true;
      file = null;
      continue;
    }
    if (inHeader) {
      if (line.startsWith("+++ ")) {
        const target = line.slice(4);
        file = target === "/dev/null" ? null : target;
      } else if (line.startsWith("@@")) {
        inHeader = false;
      }
      continue;
    }
    if (file !== null && line.startsWith("+") && SECRET.test(line.slice(1))) {
      added.push([file, line.slice(1)]);
    }
  }
  return leaksOf(added, fixtures);
}

/** The command: `--staged` or the tree; exit 1 naming the files when any holds a secret. */
export function main(args: readonly string[], cwd: string): number {
  const staged = args.includes("--staged");
  const leaks = staged ? scanStaged(cwd) : scanTree(cwd);
  if (leaks.length === 0) {
    console.log(`check:secrets: no private key or token ${staged ? "staged" : "tracked"}`);
    return 0;
  }
  console.error(
    `check:secrets: a private key or token is ${staged ? "staged" : "tracked"} in (the lines are not shown):`,
  );
  for (const leak of leaks) {
    console.error(`  ${leak}`);
  }
  console.error("Secrets live in 1Password only: reference them as op:// and run with op run.");
  return 1;
}

if (import.meta.main) {
  const root = git(process.cwd(), ["rev-parse", "--show-toplevel"]).stdout.trim();
  process.exit(main(process.argv.slice(2), root === "" ? path.resolve(".") : root));
}
