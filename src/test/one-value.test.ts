/**
 * A text is written, replaced, settled and cleared through the value that holds it (`src/lib/kept-texts.ts`)
 * and by nobody else: whoever does it by the name of a file or a note does it to another person's as well.
 */
import { readdirSync, readFileSync } from "node:fs";
import { join, relative, resolve } from "node:path";
import { expect, it } from "vitest";

const src = resolve(import.meta.dirname, "..");
const HERE = "lib/kept-texts.ts";

function sources(dir = src): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) return sources(path);
    return /\.tsx?$/.test(entry.name) && !/\.test\.|^test\//.test(relative(src, path))
      ? [relative(src, path).replace(/\\/g, "/")]
      : [];
  });
}

/** What writes the drafts and comments of files, or tells Rust that a text is over. */
const BY_NAME = [
  /leafDraftsStore\s*\.setState\(/,
  /leafDraftsStore\s*\.getState\(\)\s*\.(?!getDraft|listDrafts|getComments|drafts|comments|setOpenLeaf|renameOpenLeaf|restorableOpenLeaf|openLeaf)\w+/,
  /\b(windowReportEdits)\(/,
];

it("writes and clears no text of a file by its name", () => {
  const ALSO = {
    // The empty store of a test.
    "lib/stores/leaf-drafts.ts": BY_NAME[0],
    // The one report, of what the module says there is to tell.
    "lib/close-report.ts": BY_NAME[2],
    "lib/ipc/client.ts": BY_NAME[2],
  } as Record<string, RegExp>;
  const places = sources()
    .filter((file) => file !== HERE)
    .flatMap((file) => {
      const text = readFileSync(join(src, file), "utf8");
      return BY_NAME.filter((by) => by.test(text) && ALSO[file] !== by).map((by) => [
        file,
        String(by),
      ]);
    });
  expect(places).toEqual([]);
});

it("has no way to write or clear one in the store that everybody reads", () => {
  const store = readFileSync(join(src, "lib/stores/leaf-drafts.ts"), "utf8");
  const [, state] = store.split("export interface LeafDraftsState {");
  const [body] = state.split("\n}\n");
  const members = [...body.matchAll(/^ {2}(\w+)/gm)].map(([, name]) => name);
  expect(members.sort()).toEqual([
    "comments",
    "drafts",
    "getComments",
    "getDraft",
    "listDrafts",
    "openLeaf",
    "renameOpenLeaf",
    "restorableOpenLeaf",
    "setOpenLeaf",
  ]);
});
