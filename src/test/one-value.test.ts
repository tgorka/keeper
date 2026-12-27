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

/** What writes the drafts and comments of files, deletes drafts by string key, or tells Rust that a text is over. */
const BY_NAME = [
  /leafDraftsStore\s*\.setState\(/,
  /leafDraftsStore\s*\.getState\(\)\s*\.(?!getDraft|listDrafts|getComments|drafts|comments|setOpenLeaf|renameOpenLeaf|restorableOpenLeaf|openLeaf)\w+/,
  /\b(windowReportEdits)\(/,
  /\bdropDraft\s*\(/,
];

it("writes and clears no text of a file, note or recording by its name", () => {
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

it("exports no key-based draft deletion and owns embedded files and recording notes", () => {
  const drafts = readFileSync(join(src, "lib/kept-drafts.ts"), "utf8");
  expect(drafts).not.toMatch(/export\s+function\s+dropDraft\b/);
  expect(drafts).toMatch(/export\s+function\s+settleDraft\s*\(\s*words:\s*HeldWords/);
  expect(drafts).toMatch(/export\s+function\s+discardDraft\s*\(\s*draft:\s*KeptDraft/);

  const textFile = readFileSync(join(src, "components/viewers/use-text-file.ts"), "utf8");
  expect(textFile).toContain("new HeldWords(");
  expect(textFile).toContain(".rescue(");
  expect(textFile).toContain("settleDraft(");

  const recordingNote = readFileSync(
    join(src, "components/recording/recording-note-stub.tsx"),
    "utf8",
  );
  expect(recordingNote).toContain("new HeldWords(");
  expect(recordingNote).toContain(".rescue(");
  expect(recordingNote).toContain("settleDraft(");

  const commentsPanel = readFileSync(
    join(src, "components/viewers/comments/comments-panel.tsx"),
    "utf8",
  );
  expect(commentsPanel).toContain("new HeldWords(");
  expect(commentsPanel).toContain(".rescue(");
});

it("guards stale calls inside HeldFile and persists passage comments on an owned value", () => {
  const kept = readFileSync(join(src, HERE), "utf8");
  const heldClass = kept.slice(
    kept.indexOf("export class HeldFile"),
    kept.indexOf("export const holdFile"),
  );
  // Passage comments must reach Rust through an owned HeldWords instance.
  expect(heldClass).toContain("#comments: HeldWords");
  expect(heldClass).toContain("this.#comments.rescue(");
  expect(heldClass).toContain("this.#comments.saved(");

  // putBack must guard against closed and non-present editors.
  const putBack = heldClass.slice(heldClass.indexOf("putBack("));
  expect(putBack).toContain("this.#closed");
  expect(putBack).toContain("!this.#isPresent");

  // Every direct leafDraftsStore write inside HeldFile must sit in a method guarded by `#isPresent` or `this.draft`.
  const methods = heldClass.split(/\n {2}(?=(?:get |set )?\w+\()/g).slice(1);
  for (const method of methods) {
    if (/\b(changeDraft|changeComments)\(/.test(method)) {
      expect(method).toMatch(/this\.#isPresent|this\.draft|wasPresent/);
    }
  }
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
    "setOpenLeafEntryId",
  ]);
});
