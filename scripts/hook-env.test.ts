/** A push runs these tests with the pushed repository's address in the environment (`vitest.config.ts`). */
import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { expect, it } from "vitest";

it("gives a test no repository but the one it stands in", () => {
  const scratch = mkdtempSync(join(tmpdir(), "hook-env-"));
  try {
    const pushed = join(scratch, "pushed.git");
    const shows = `console.log(Object.keys(process.env).filter((n) => /^GIT_(DIR|INDEX_FILE)$/.test(n)).length)`;
    const script = `const { default: _ } = await import(${JSON.stringify(resolve(import.meta.dirname, "../vitest.config.ts"))}); ${shows}`;
    const left = execFileSync("bun", ["-e", script], {
      cwd: resolve(import.meta.dirname, ".."),
      encoding: "utf8",
      env: { ...process.env, GIT_DIR: pushed, GIT_INDEX_FILE: join(pushed, "index") },
    });
    expect(left.trim()).toBe("0");
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
});
