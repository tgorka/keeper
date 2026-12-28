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

/** How often each file does `what`, for those that do. */
const times = (what: RegExp) =>
  Object.fromEntries(
    sources
      .map(([path, source]) => [path, source.match(what)?.length ?? 0] as const)
      .filter(([, count]) => count > 0),
  );

/**
 * Whoever may answer that something is not kept says to `countNow` what that is. A new one is counted here once a test of it counts:
 * those of `editors-answer.test.tsx`, `other-editors.test.tsx`, `counted-now.test.tsx`, `keeperbook/session/kept-work.test.ts` and
 * `a2ui-app.test.ts`.
 */
it("knows everybody who writes when keeper asks, and where their words are counted", () => {
  expect(times(/(?<!function )\bwritesWhenAsked\(/g)).toEqual({
    "components/approval/drafts-stone-body.tsx": 1,
    // The draft, and the files that are not sent.
    "components/chat/composer.tsx": 2,
    "components/companion-chat/companion-chat.tsx": 1,
    "components/recording/recording-note-stub.tsx": 1,
    "components/rooms/room-view.tsx": 1,
    "hooks/use-notes-body.ts": 1,
    "lib/keeperbook/session/open-page.ts": 1,
    "lib/kept-between.ts": 1,
    "lib/kept-store-texts.ts": 1,
    "lib/places/workflows-form.ts": 1,
    "lib/stores/a2ui-app.ts": 1,
    "lib/stores/outbox.ts": 1,
    "lib/typed-fields.ts": 1,
  });
});

/** One that writes and says that it holds nothing is a hole, but where its words are counted by another. */
it("knows who holds nothing themselves, and who counts it for them", () => {
  expect(
    times(
      /\b(?:writesWhenAsked|saysWhatItHolds)\((?:(?!\bwritesWhenAsked\().)*?\(\) => \[\],?\s*\)/gs,
    ),
  ).toEqual({
    // `useKeptDraft` beside it, while the note stands there (`other-editors.test.tsx`).
    "components/recording/recording-note-stub.tsx": 1,
    // Its words are told as they are typed, and `kept-texts.ts` counts them (`counted-now.test.tsx`).
    "hooks/use-notes-body.ts": 1,
    // `countNow` asks `unansweredFields` itself (`counted-now.test.tsx`).
    "lib/typed-fields.ts": 1,
  });
});
