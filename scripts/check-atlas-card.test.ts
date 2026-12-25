import { spawnSync } from "node:child_process";
import {
  appendFileSync,
  cpSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { LIMITS } from "../src/atlas-card/contract";
import { ATLAS_CARD_PAGE, ATLAS_CARD_SOURCE } from "../vite.atlas-card.config";
import { atlasCardProblems, BUILD_COMMAND } from "./check-atlas-card";

const dirs: string[] = [];

afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

function temporary(): string {
  const dir = mkdtempSync(path.join(tmpdir(), "keeper-atlas-card-"));
  dirs.push(dir);
  return dir;
}

/** A copy of the page's source, to change without touching the repository's. */
function copy(): string {
  const dir = path.join(temporary(), "source");
  cpSync(ATLAS_CARD_SOURCE, dir, { recursive: true });
  return dir;
}

/** The least page there is, for a script of the test's own. */
const BARE =
  '<!doctype html><html><head></head><body><script type="module" src="./main.ts"></script></body></html>';

/** Replace `from`, which `file` must hold, by `to`. */
function edit(file: string, from: string, to: string): void {
  const text = readFileSync(file, "utf8");
  expect(text).toContain(from);
  writeFileSync(file, text.replace(from, to));
}

const committed = () => readFileSync(ATLAS_CARD_PAGE, "utf8");

/** The check itself, as `bun run check` runs it. */
function check(source: string, page: string = ATLAS_CARD_PAGE) {
  const script = path.resolve("scripts/check-atlas-card.ts");
  const run = spawnSync("bun", ["run", script, source, page], { encoding: "utf8" });
  return { status: run.status, said: run.stderr };
}

/** What `source` builds, under the caller's `NODE_ENV`. */
function built(source: string, nodeEnv = "production"): string {
  const code = `import { buildAtlasCard } from "./scripts/check-atlas-card";
    process.stdout.write(await buildAtlasCard(${JSON.stringify(source)}));`;
  const env = { ...process.env, NODE_ENV: nodeEnv };
  const run = spawnSync("bun", ["-e", code], { encoding: "utf8", env });
  expect(run.status, run.stderr).toBe(0);
  return run.stdout;
}

describe("check:atlas-card", () => {
  it("passes the committed page, wherever its source is built", () => {
    expect(check(ATLAS_CARD_SOURCE)).toMatchObject({ status: 0 });
    expect(check(copy())).toMatchObject({ status: 0 });
    const linked = path.join(temporary(), "linked");
    symlinkSync(copy(), linked);
    expect(check(linked)).toMatchObject({ status: 0 });
  });

  // Its markup, its script and a style of it: whatever files the page is made of, these two exist.
  it.each<[string, (source: string) => void]>([
    ["markup", (source) => edit(path.join(source, "index.html"), "</body>", "x</body>")],
    ["script", (source) => appendFileSync(path.join(source, "main.ts"), "\ndocument.title='x';")],
    [
      "style",
      (source) => {
        writeFileSync(path.join(source, "one-more.css"), "main{order:1}");
        appendFileSync(path.join(source, "main.ts"), '\nimport "./one-more.css";');
      },
    ],
  ])("fails when the page's %s changed, and names the command that builds it", (_what, change) => {
    const source = copy();
    change(source);
    const { status, said } = check(source);
    expect(status).toBe(1);
    expect(said).toContain(BUILD_COMMAND);
  });

  it("fails when one character of the built page changed, or the page is missing", () => {
    const page = path.join(temporary(), "atlas-v1.html");
    expect(check(ATLAS_CARD_SOURCE, page)).toMatchObject({ status: 1 });
    writeFileSync(page, committed().replace("<body", "<Body"));
    const { status, said } = check(ATLAS_CARD_SOURCE, page);
    expect(status).toBe(1);
    expect(said).toContain(BUILD_COMMAND);
  });

  it("keeps a script that spells its own end, or a $ pattern, inside its element", () => {
    const source = temporary();
    writeFileSync(path.join(source, "index.html"), BARE);
    const text = "</script><script>1</script><!-- $& $' $`";
    writeFileSync(path.join(source, "main.ts"), `document.title = ${JSON.stringify(text)};`);
    const page = new DOMParser().parseFromString(built(source), "text/html");
    expect(page.scripts).toHaveLength(1);
    expect(page.body.textContent?.trim()).toBe("");
    const script = page.scripts[0]?.textContent ?? "";
    const title = new Function("document", `${script}; return document.title;`)({});
    expect(title).toBe(text);
  });

  it("builds the same page whatever environment it is built in", () => {
    const source = temporary();
    writeFileSync(path.join(source, "index.html"), BARE);
    writeFileSync(
      path.join(source, "main.ts"),
      "document.title = [import.meta.env.DEV, import.meta.env.PROD, process.env.NODE_ENV].join();",
    );
    const page = built(source);
    for (const nodeEnv of ["test", "development"]) expect(built(source, nodeEnv)).toBe(page);
  });

  it("fails for a page over its size, or one that names another file", () => {
    const over = "x".repeat(LIMITS.page_bytes + 1);
    expect(atlasCardProblems(over, over)).toHaveLength(1);
    for (const page of ['<script src="a.js"></script>', '<link rel="stylesheet" href="a.css">']) {
      expect(atlasCardProblems(page, page), page).toHaveLength(1);
    }
    const inline = "<script>const s = '<link>';</script>";
    expect(atlasCardProblems(inline, inline)).toEqual([]);
  });
});
