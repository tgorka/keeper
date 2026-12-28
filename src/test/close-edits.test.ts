import { readdirSync, readFileSync } from "node:fs";
import { resolve } from "node:path";
import { expect, it } from "vitest";

const src = resolve(import.meta.dirname, "..");
const sources = readdirSync(src, { recursive: true, encoding: "utf8" })
  .map((path) => path.replace(/\\/g, "/"))
  .filter((path) => /\.tsx?$/.test(path) && !/\.test\.|^test\//.test(path))
  .sort()
  .map((path) => [path, readFileSync(resolve(src, path), "utf8")] as const);
const those = (which: (source: string) => boolean) =>
  sources.filter(([, source]) => which(source)).map(([path]) => path);

/** A page that hands text over on leaving must also report it while the editor is open. */
it("reports on-screen edits from every component that keeps typed text", () => {
  const missed = those(
    (source) =>
      /\b(?:useKeptDraft|keepDraft|takeDraft)\(/.test(source) &&
      source.includes('from "@/lib/kept-drafts"') &&
      !/\b(?:useUnkeptFile|useSessionDraft)\(/.test(source),
  );
  expect(missed).toEqual([
    // No editor: it keeps the words of a card that is gone, and what is kept is reported by itself (`counted-now.test.tsx`).
    "components/approval/own-drafts.ts",
    // `countNow` asks it wherever it is used (`editors-answer.test.tsx`), and the quit question has its names from its texts.
    "hooks/use-kept-field.ts",
  ]);
});

/**
 * Whoever may answer that something is not kept says to `countNow` what that is. A new one is named here once a test of it counts:
 * those of `editors-answer.test.tsx`, `other-editors.test.tsx`, `counted-now.test.tsx`, `keeperbook/session/kept-work.test.ts` and
 * `a2ui-app.test.ts`.
 */
it("knows everybody who writes when keeper asks, and where their words are counted", () => {
  expect(those((source) => /(?<!function )\bwritesWhenAsked\(/.test(source))).toEqual([
    "components/approval/drafts-stone-body.tsx",
    "components/chat/composer.tsx",
    "components/companion-chat/companion-chat.tsx",
    "components/recording/recording-note-stub.tsx",
    "components/rooms/room-view.tsx",
    "hooks/use-notes-body.ts",
    "lib/keeperbook/session/open-page.ts",
    "lib/kept-between.ts",
    "lib/kept-store-texts.ts",
    "lib/places/workflows-form.ts",
    "lib/stores/a2ui-app.ts",
    "lib/stores/outbox.ts",
    "lib/typed-fields.ts",
  ]);
});
