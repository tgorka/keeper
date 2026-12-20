import { spawnSync } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";

// `--spawn`'s seeded proofs (security review LOW 7): a copy of keeperd's and
// keeper-daemon's sources, each case seeding one fork-to-exec form the gate
// must refuse, run through the real script.

const root = path.resolve(__dirname, "..");
const script = path.join(root, "scripts", "check-keeperd-frameworks.sh");
const realStart = path.join(root, "src-tauri/crates/keeper-daemon/src/start.rs");
const dirs: string[] = [];

/** A crates directory holding keeperd's `main.rs` and keeper-daemon's real `start.rs`. */
function crates(): { dir: string; start: string; other: string } {
  const dir = mkdtempSync(path.join(tmpdir(), "keeperd-frameworks-"));
  dirs.push(dir);
  mkdirSync(path.join(dir, "keeperd/src"), { recursive: true });
  mkdirSync(path.join(dir, "keeper-daemon/src"), { recursive: true });
  writeFileSync(path.join(dir, "keeperd/src/main.rs"), "fn main() {}\n");
  const start = path.join(dir, "keeper-daemon/src/start.rs");
  cpSync(realStart, start);
  return { dir, start, other: path.join(dir, "keeper-daemon/src/other.rs") };
}

function gate(dir: string): { status: number | null; said: string } {
  const run = spawnSync("bash", [script, "--spawn", dir], { encoding: "utf8" });
  return { status: run.status, said: `${run.stdout}${run.stderr}` };
}

/** `start.rs` with `code` added at its end. */
function seedStart(start: string, code: string) {
  writeFileSync(start, `${readFileSync(start, "utf8")}\n${code}\n`);
}

afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

describe("check-keeperd-frameworks --spawn", () => {
  it("passes keeper's own start.rs", () => {
    const { dir } = crates();
    expect(gate(dir)).toMatchObject({ status: 0 });
  });

  it.each([
    ["a method call", "fn f(c: &mut Command) { unsafe { c.pre_exec(|| Ok(())); } }"],
    ["before_exec", "fn f(c: &mut Command) { c.before_exec(|| Ok(())); }"],
    [
      "a path call",
      "fn f(c: &mut Command) { unsafe { CommandExt::pre_exec(&mut c, || Ok(())); } }",
    ],
    [
      "a method name at a line's end",
      "fn f(c: &mut Command) {\n    unsafe {\n        c.pre_exec\n            (|| Ok(()));\n    }\n}",
    ],
    ["a dot at a line's end", "fn f(c: &mut Command) {\n    c.\n        fd_mappings(vec![]);\n}"],
    ["a second preserved_fds", "fn f(c: &mut Command) { c.preserved_fds(vec![]); }"],
    [
      "a renamed import",
      "use std::os::unix::process::CommandExt;\nuse CommandExt::pre_exec as hook;",
    ],
    ["a trailing comment", "fn f() {} // c.pre_exec is fine here"],
    [
      "posix_spawn",
      "fn f() { unsafe { libc::posix_spawn(std::ptr::null_mut(), p, a, b, c, d); } }",
    ],
    ["posix_spawnp, named", "use libc::posix_spawnp as spawn;"],
  ])("refuses %s in start.rs", (_, code) => {
    const { dir, start } = crates();
    seedStart(start, code);
    const ran = gate(dir);
    expect(ran.status, ran.said).toBe(1);
    expect(ran.said).toContain("check-keeperd-frameworks:");
  });

  it.each([
    ["pre_exec", "fn f(c: &mut Command) { unsafe { c.pre_exec(|| Ok(())); } }"],
    ["before_exec", "fn f(c: &mut Command) {\n    c.before_exec\n    (|| Ok(()));\n}"],
    ["a path call", "fn f(c: &mut Command) { CommandExt::pre_exec(&mut c, || Ok(())); }"],
    ["posix_spawn", "// posix_spawn would do"],
    ["posix_spawnp", "fn f() { unsafe { libc::posix_spawnp(p, f, a, b, c, d); } }"],
  ])("refuses %s anywhere else", (_, code) => {
    const { dir, other } = crates();
    writeFileSync(other, `${code}\n`);
    const ran = gate(dir);
    expect(ran.status, ran.said).toBe(1);
    expect(ran.said).toContain("only keeper-daemon/src/start.rs may fork");
  });
});
