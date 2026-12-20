/**
 * The secret scan over a throwaway repository. Every refused header and token is built at run time
 * from pieces, so this file itself holds nothing the scanner refuses.
 */
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { afterAll, afterEach, beforeAll, describe, expect, it, vi } from "vitest";
import { FIXTURES, lineHash, main, SECRET_PATTERN, scanStaged, scanTree } from "./check-secrets";

const DASHES = "-".repeat(5);
const header = (kind: string) =>
  `${DASHES}BEGIN ${kind === "" ? "" : `${kind} `}PRIVATE KEY${DASHES}`;
const BODY = "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7";
const pemOf = (kind: string) => `${header(kind)}\n${BODY}\n${DASHES}END PRIVATE KEY${DASHES}\n`;
const TOKEN = ["syt", "dGdvcmth", "yXkQzLmNoPqRsTuVwXy", "1a2B3c"].join("_");

// A git hook (lefthook's pre-push runs this suite) exports GIT_DIR, GIT_INDEX_FILE, GIT_WORK_TREE
// and friends for the repository being pushed. Inherited by the git commands below, they would
// point every throwaway repository at keeper's own. Every git child of this file — the test's own
// and the scanner's — runs without them; the scanner itself keeps a hook's environment on purpose.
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

const repos: string[] = [];
afterEach(() => {
  for (const dir of repos.splice(0)) {
    rmSync(dir, { recursive: true, force: true });
  }
  vi.restoreAllMocks();
});

function git(cwd: string, ...args: string[]) {
  const run = spawnSync("git", args, { cwd, encoding: "utf8" });
  expect(run.status, run.stderr).toBe(0);
}

/** A repository with `files` committed. */
function repo(files: Record<string, string> = {}): string {
  const dir = mkdtempSync(path.join(tmpdir(), "keeper-secrets-"));
  repos.push(dir);
  git(dir, "init", "-q");
  git(dir, "config", "user.email", "test@example.invalid");
  git(dir, "config", "user.name", "test");
  git(dir, "config", "commit.gpgsign", "false");
  write(dir, { "README.md": "keeper\n", ...files });
  git(dir, "add", "-A");
  git(dir, "commit", "-q", "--no-verify", "-m", "start");
  return dir;
}

function write(dir: string, files: Record<string, string>) {
  for (const [name, text] of Object.entries(files)) {
    mkdirSync(path.dirname(path.join(dir, name)), { recursive: true });
    writeFileSync(path.join(dir, name), text);
  }
}

describe("check:secrets", () => {
  it.each([
    "RSA",
    "EC",
    "OPENSSH",
    "DSA",
    "ENCRYPTED",
    "",
  ])("refuses a staged %s private key and names only the file", (kind) => {
    const dir = repo();
    write(dir, { "keys/signing.pem": pemOf(kind), "ok.txt": "nothing here\n" });
    git(dir, "add", "-A");
    expect(scanStaged(dir, {})).toEqual(["keys/signing.pem"]);
  });

  it("refuses a staged Matrix token", () => {
    const dir = repo();
    write(dir, { "src/config.ts": `export const token = "${TOKEN}";\n` });
    git(dir, "add", "-A");
    expect(scanStaged(dir, {})).toEqual(["src/config.ts"]);
  });

  it("reads an added line that begins with ++ as a line, not a file name", () => {
    const dir = repo();
    write(dir, { "notes.md": `++ ${header("RSA")}\n` });
    git(dir, "add", "-A");
    expect(scanStaged(dir, {})).toEqual(["notes.md"]);
  });

  it("passes a staged diff with none, and a public key", () => {
    const dir = repo();
    write(dir, {
      "a.txt": `${DASHES}BEGIN PUBLIC KEY${DASHES}\nMFkw\n`,
      "b.txt": `syt_short\n${["BEGIN", "PRIVATE KEY"].join(" ")} without its dashes\n`,
    });
    git(dir, "add", "-A");
    expect(scanStaged(dir, {})).toEqual([]);
  });

  it("reads only the lines a commit adds", () => {
    const dir = repo({ "old.pem": pemOf("RSA") });
    write(dir, { "old.pem": `${pemOf("RSA")}# a comment\n` });
    git(dir, "add", "-A");
    expect(scanStaged(dir, {})).toEqual([]);
    expect(scanTree(dir, {})).toEqual(["old.pem"]);
  });

  it("allows a fixture's pinned line only: a changed line or a new one is refused", () => {
    const pinned = `["${header("RSA")}",`;
    const fixtures = { "vectors.json": { lines: [lineHash(pinned)], why: "a test vector" } };
    const dir = repo({ "vectors.json": `${pinned}\n"plain"]\n` });
    expect(scanTree(dir, fixtures)).toEqual([]);

    // The same line, staged again with other lines around it: allowed.
    write(dir, { "vectors.json": `"first",\n  ${pinned}  \n"plain"]\n` });
    git(dir, "add", "-A");
    expect(scanStaged(dir, fixtures)).toEqual([]);
    expect(scanTree(dir, fixtures)).toEqual([]);

    // The pinned line changed (a real key in place of the fake one): refused.
    git(dir, "commit", "-q", "--no-verify", "-m", "same");
    write(dir, { "vectors.json": `"first",\n["${header("RSA")}MIIEow",\n"plain"]\n` });
    git(dir, "add", "-A");
    expect(scanStaged(dir, fixtures)).toEqual(["vectors.json"]);
    expect(scanTree(dir, fixtures)).toEqual(["vectors.json"]);

    // A new matching line beside the pinned one: refused.
    write(dir, { "vectors.json": `"first",\n${pinned}\n"${TOKEN}"]\n` });
    git(dir, "add", "-A");
    expect(scanStaged(dir, fixtures)).toEqual(["vectors.json"]);
    expect(scanTree(dir, fixtures)).toEqual(["vectors.json"]);
  });

  it("matches in any letter case", () => {
    const dir = repo();
    write(dir, {
      "lower.pem": `${header("rsa").toLowerCase()}\n${BODY}\n`,
      "upper.txt": `${TOKEN.replace("syt", "SYT")}\n`,
    });
    git(dir, "add", "-A");
    expect(scanStaged(dir, {})).toEqual(["lower.pem", "upper.txt"]);
    expect(scanTree(dir, {})).toEqual(["lower.pem", "upper.txt"]);
  });

  it("scans every tracked file by default", () => {
    const dir = repo({ "deep/dir/key.txt": pemOf("") });
    expect(scanTree(dir, {})).toEqual(["deep/dir/key.txt"]);
  });

  it("exits 1 naming files and printing no key bytes", () => {
    const dir = repo();
    write(dir, { "leak.pem": pemOf("OPENSSH") });
    git(dir, "add", "-A");
    const lines: string[] = [];
    vi.spyOn(console, "error").mockImplementation((...args: unknown[]) => {
      lines.push(args.join(" "));
    });
    vi.spyOn(console, "log").mockImplementation((...args: unknown[]) => {
      lines.push(args.join(" "));
    });
    expect(main(["--staged"], dir)).toBe(1);
    // Staged is tracked: the tree scan sees it too.
    expect(main([], dir)).toBe(1);
    const printed = lines.join("\n");
    expect(printed).toContain("leak.pem");
    expect(printed).not.toContain(BODY);
    expect(printed).not.toContain("BEGIN");
  });

  it("passes the committed tree, whose fixtures are the listed fake values", () => {
    expect(scanTree(process.cwd())).toEqual([]);
    for (const [file, { lines, why }] of Object.entries(FIXTURES)) {
      expect(lines.length, file).toBeGreaterThan(0);
      for (const hash of lines) {
        expect(hash, file).toMatch(/^[0-9a-f]{64}$/);
      }
      expect(why, file).not.toBe("");
    }
  });

  it("matches what the old pre-commit grep matched", () => {
    const pattern = new RegExp(SECRET_PATTERN, "i");
    expect(pattern.test(header("RSA"))).toBe(true);
    expect(pattern.test(header("OPENSSH"))).toBe(true);
    expect(pattern.test(header("EC"))).toBe(true);
    expect(pattern.test(TOKEN)).toBe(true);
  });
});
