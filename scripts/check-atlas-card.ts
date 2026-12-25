#!/usr/bin/env bun
/**
 * Holds the committed page of the atlas card to its source (companion E04 S1, E04-REQ-03): builds
 * `src/atlas-card/` in memory and compares it, byte for byte, with
 * `src-tauri/crates/keeper-cli/assets/atlas-v1.html`, the file `keeper-cli mcp` serves. It also
 * fails when the page is over the contract's size, or names a script or a style of another file:
 * a host's policy for the page would load neither.
 *
 * It writes nothing. Run: bun run check:atlas-card (part of `bun run check`). Its own test gives it
 * another source and another page: `bun run scripts/check-atlas-card.ts <source> <page>`.
 */
import { existsSync, readFileSync, realpathSync } from "node:fs";
import path from "node:path";
import { LIMITS } from "../src/atlas-card/contract";
import { ATLAS_CARD_PAGE, ATLAS_CARD_SOURCE, atlasCardConfig } from "../vite.atlas-card.config";

/** What to run when the page and its source differ. */
export const BUILD_COMMAND = "bun run build:atlas-card";

/** The page the build of `source` writes. */
export async function buildAtlasCard(source: string = ATLAS_CARD_SOURCE): Promise<string> {
  // Loaded here, so that a test under jsdom may import this file: esbuild refuses to load there.
  const { build } = await import("vite");
  // Where it really is: rollup follows a link in the path (macOS' temporary folder is behind one) and
  // vite does not, so the page would lie outside its own root.
  const config = atlasCardConfig(realpathSync(source));
  const built = await build({ ...config, build: { ...config.build, write: false } });
  const files = [built].flat().flatMap((one) => ("output" in one ? one.output : []));
  const [page] = files;
  if (files.length !== 1 || page?.type !== "asset") {
    throw new Error(`the atlas card's build wrote ${files.length} files, not one page`);
  }
  return String(page.source);
}

/** What is wrong with `committed`, given what its source builds; empty when nothing is. */
export function atlasCardProblems(committed: string | null, built: string): string[] {
  const problems: string[] = [];
  const page = path.relative(process.cwd(), ATLAS_CARD_PAGE);
  if (committed === null) problems.push(`${page} is missing: run \`${BUILD_COMMAND}\``);
  else if (committed !== built) {
    problems.push(`${page} is not what src/atlas-card builds: run \`${BUILD_COMMAND}\``);
  }
  const bytes = Buffer.byteLength(built);
  if (bytes > LIMITS.page_bytes) {
    problems.push(`the page is ${bytes} bytes, over the contract's ${LIMITS.page_bytes}`);
  }
  // The elements alone: the text inside a script or a style is not markup.
  const markup = built.replace(/(<(script|style)\b[^>]*>)[\s\S]*?(<\/\2>)/gi, "$1$3");
  if (/<script\b[^>]*\ssrc\b/i.test(markup) || /<link\b/i.test(markup)) {
    problems.push("the page names another file, which no host would load");
  }
  return problems;
}

if (import.meta.main) {
  const [source = ATLAS_CARD_SOURCE, page = ATLAS_CARD_PAGE] = process.argv.slice(2);
  const committed = existsSync(page) ? readFileSync(page, "utf8") : null;
  const built = await buildAtlasCard(path.resolve(source));
  const problems = atlasCardProblems(committed, built);
  for (const problem of problems) console.error(`check:atlas-card: ${problem}`);
  if (problems.length > 0) process.exit(1);
  console.log(`check:atlas-card: passed (${Buffer.byteLength(built)} bytes)`);
}
