/**
 * Whatever a person writes in stands under one key in each window (`src/hooks/use-turn.ts`): when somebody
 * else may be here it goes down whole. A new place that holds words has to be put on this list, and so
 * under one of the roots; what holds none does not call these.
 */
import { readdirSync, readFileSync } from "node:fs";
import { join, relative, resolve } from "node:path";
import { expect, it } from "vitest";

const src = resolve(import.meta.dirname, "..");
const read = (file: string) => readFileSync(join(src, file), "utf8");

/** The element of each window that everything a person writes in stands under. */
const ROOTS = {
  "components/layout/app-shell.tsx": '<div className="flex min-h-0 min-w-0 flex-1" key={editors}>',
  "capture-main.tsx": "<SystemTheme key={editors}>",
  "journey-main.tsx": "key={editors}",
  "lib/contributions/messages-window.tsx": "<OneRoom key={editors} />",
};

/** What holds words that are not on the disk yet. Each is mounted under a root above, and nowhere else. */
const HOLDS_WORDS = [
  "components/agents/session-view.tsx",
  "components/approval/approval-pane.tsx",
  "components/approval/drafted-section.tsx",
  "components/approval/drafts-stone-body.tsx",
  "components/chat/composer.tsx",
  "components/chat/room-people/inline-edit.tsx",
  "components/chat/room-people/new-group.tsx",
  "components/graph-journey/leaf-viewer.tsx",
  "components/graph-journey/rules-dialog.tsx",
  "components/graph-journey/topic-dialog.tsx",
  "components/graph/node-panel.tsx",
  "components/keeperbook/page/keeperbook-page.tsx",
  "components/layout/recording-summary-card.tsx",
  "components/notes/note-editor.tsx",
  "components/recording/recording-note-stub.tsx",
  "components/rooms/create-room-form.tsx",
  "components/sessions/promote-panel.tsx",
  "components/transcription/transcript-viewer.tsx",
  "components/viewers/comments/comments-panel.tsx",
  "components/viewers/use-text-file.ts",
  "components/voice/dictation-mic.tsx",
];
const HOLDS =
  /\b(useUnkeptFile|useSessionDraft|useKeptDraft|useKeptField|useNotesBody|writesWhenAsked|holdFile)\(|<KeepsText\b/;

function sources(dir = src): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) return sources(path);
    return /\.tsx?$/.test(entry.name) && !entry.name.includes(".test.")
      ? [relative(src, path).replace(/\\/g, "/")]
      : [];
  });
}

it("has one key on the root of what a person writes in, in every window", () => {
  for (const [file, root] of Object.entries(ROOTS)) {
    const text = read(file);
    expect(text, file).toContain(root);
    expect(text, file).toContain("const editors = useEditorsKey(");
  }
});

it("has the same key on the dialogs that stand beside that root and are written in", () => {
  const shell = read("components/layout/app-shell.tsx");
  for (const dialog of ["LazyNewChatDialog", "LazyTranscribeAFileHost"]) {
    expect(shell).toContain(`<${dialog} key={editors} />`);
  }
});

it("knows every place that holds a person's words", () => {
  const places = sources().filter(
    (file) => file.startsWith("components/") && HOLDS.test(read(file)),
  );
  const local = (file: string) => /const \[\w+, setDraft\] = useState/.test(read(file));
  expect(places.filter((file) => !local(file) || HOLDS_WORDS.includes(file)).sort()).toEqual(
    HOLDS_WORDS,
  );
});
