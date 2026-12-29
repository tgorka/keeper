/**
 * Every field a person can type in, by who answers for its words when keeper quits (`src/lib/field-marks.ts`, `src/lib/typed-fields.ts`). Whoever
 * adds one decides that here: it keeps its words (`use-kept-field.ts`, and nothing to write here), or it stands on one of these
 * short lists with the reason.
 *
 * It reads the source and knows a field by its name: one that is drawn under another name (`const Field = Input`) goes unseen. What is
 * typed there is not lost sight of in the page: `typed-fields.ts` looks at every field, and says of one without a mark that it is not kept.
 */
import { readdirSync, readFileSync } from "node:fs";
import { join, relative, resolve } from "node:path";
import { expect, it } from "vitest";

const src = resolve(import.meta.dirname, "..");
const read = (file: string) => readFileSync(join(src, file), "utf8");
function sources(dir = src): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) return sources(path);
    const file = relative(src, path).replace(/\\/g, "/");
    return /\.tsx?$/.test(file) && !/\.test\.|^test\/|^components\/ui\//.test(file) ? [file] : [];
  });
}

type Counts = Record<string, number>;

/** Marked `KEPT` by hand, and how often: where its words are kept. Each names what registers it. */
const KEPT_BY: Record<string, [number, string]> = {
  "components/a2ui/catalog.tsx": [1, "lib/stores/a2ui-app.ts: writesWhenAsked("],
  "components/approval/drafted-section.tsx": [1, "lib/stores/proposed-drafts.ts: words.rescue("],
  "components/approval/drafts-stone-body.tsx": [
    1,
    "components/approval/drafts-stone-body.tsx: useKeptDraft(",
  ],
  "components/chat/composer.tsx": [1, "components/chat/composer.tsx: writesWhenAsked("],
  "components/companion-chat/companion-chat.tsx": [
    1,
    "components/companion-chat/companion-chat.tsx: writesWhenAsked(",
  ],
  "components/graph-journey/rules-dialog.tsx": [
    1,
    "components/graph-journey/rules-dialog.tsx: <KeepsText",
  ],
  "components/graph/node-panel.tsx": [2, "components/graph/node-panel.tsx: useKeptDraft("],
  "components/keeperbook/page/text-editor.tsx": [
    1,
    "lib/keeperbook/session/open-page.ts: writesWhenAsked(keepAll,",
  ],
  "components/notes/note-editor.tsx": [1, "hooks/use-notes-body.ts: writesWhenAsked("],
  // On the form, for the fields in it.
  "components/recording/recording-meta-card.tsx": [
    0,
    "lib/stores/recording-meta.ts: keepsTextsOf(",
  ],
  "components/recording/recording-note-stub.tsx": [
    1,
    "components/recording/recording-note-stub.tsx: writesWhenAsked(",
  ],
  "components/rooms/room-view.tsx": [1, "components/rooms/room-view.tsx: writesWhenAsked("],
  "components/viewers/comments/comments-panel.tsx": [
    1,
    "components/viewers/comments/comments-panel.tsx: .rescue(",
  ],
  // An editor of files: whoever draws it has the text.
  "components/viewers/markdown-preview.ts": [
    1,
    "components/viewers/use-text-file.ts: useKeptDraft(",
  ],
  "components/viewers/raw-rendered-view.tsx": [
    1,
    "components/viewers/use-text-file.ts: useKeptDraft(",
  ],
  "components/viewers/text-editor-host.ts": [
    1,
    "components/viewers/use-text-file.ts: useKeptDraft(",
  ],
  "lib/places/workflows-form.ts": [1, "lib/places/workflows-form.ts: writesWhenAsked("],
  "lib/places/workflows-model.ts": [5, "lib/places/workflows-form.ts: writesWhenAsked("],
};

/** The fields of these stand in a form that has the mark. */
const IN_A_KEPT_FORM: Counts = {
  "components/layout/recording-summary-card.tsx": 1,
  "components/recording/recording-meta-fields.tsx": 5,
  "components/tags/tag-vocabulary-input.tsx": 1,
};

/** Passwords, keys and codes: neither read nor kept. */
const SECRETS = [
  "components/account/account-setup-sheet.tsx: the link of a device's set-up",
  "components/auth/login-screen.tsx: the code from the mail",
  "components/auth/login-screen.tsx: the password",
  "components/bridges/bridge-login-sheet.tsx: a network's code",
  "components/bridges/bridge-login-sheet.tsx: whatever else a network asks for",
  "components/lock/unlock-screen.tsx: the password of this computer",
  "components/settings/agents-server-section.tsx: a pairing code",
  "components/settings/connection-form.tsx: where the secret is kept, or the secret itself",
  "components/settings/key-backup-dialog.tsx: the recovery key",
  "components/settings/model-providers-section.tsx: the provider's token",
];

const SEARCH =
  "a search or a filter: its answer is what is wanted, and it is asked again in a moment";
const WHO = "who signs in, or is looked for: asked again with the next try";
const BUTTON = "shows on what its button saved, and says until then that it is not";
const LEAVING = "saved as the person leaves the field";
/** Marked `savedWhen` or `SAVED_ON_LEAVING`: the field stands there after it was saved, and its form knows whether it is. */
const SAVES: Record<string, [number, string]> = {
  "components/companion/companion-pinned.tsx": [1, BUTTON],
  "components/files/drive-roles.tsx": [1, BUTTON],
  "components/graph-journey/places/place-stone.tsx": [1, LEAVING],
  "components/keeperbook/page/contents-panel.tsx": [1, LEAVING],
  "components/keeperbook/page/rename-panel.tsx": [1, BUTTON],
  "components/notes/editor/csv-table.ts": [1, "a cell of a table, written as the person leaves it"],
  "components/notes/properties-panel.tsx": [3, LEAVING],
  "components/notes/search-settings.tsx": [1, LEAVING],
  "components/recording/recording-destination-controls.tsx": [1, BUTTON],
  "components/settings/agents-server-section.tsx": [1, BUTTON],
  "components/settings/device-name-section.tsx": [1, BUTTON],
  "components/settings/left-out-section.tsx": [1, LEAVING],
  "components/settings/push-gateway-field.tsx": [1, BUTTON],
  "components/settings/recording-settings-controls.tsx": [2, LEAVING],
  "components/settings/settings-dialog.tsx": [
    2,
    "saved as it is typed, and says where that failed",
  ],
  "components/voice/voice-wake.tsx": [2, BUTTON],
};

/** Marked `NOTHING_TO_KEEP`: there is nothing a person would miss. */
const NOTHING: Record<string, [number, string]> = {
  "components/auth/login-screen.tsx": [3, WHO],
  "components/chat/new-chat-dialog.tsx": [1, WHO],
  "components/graph-journey/cypher/cypher-panel.tsx": [1, SEARCH],
  "components/graph-journey/cypher/editor.ts": [1, SEARCH],
  "components/graph-journey/chips.tsx": [1, SEARCH],
  "components/graph-journey/river-stone-face.tsx": [1, SEARCH],
  "components/graph-journey/search-bar.tsx": [1, SEARCH],
  "components/account/account-dialogs.tsx": [1, "typed to confirm that an account is removed"],
  "components/layout/phone-search-surface.tsx": [1, SEARCH],
  "components/notes/attach-to-note-dialog.tsx": [1, SEARCH],
  "components/notes/editor/find-panel.tsx": [2, "a search in the note, and what replaces it"],
  "components/notes/format-toolbar.tsx": [3, "an emoji's name, and the size of a new table"],
  "components/notes/media-picker-dialog.tsx": [1, SEARCH],
  "components/notes/search-field.tsx": [1, SEARCH],
  "components/notes/signed-popover.tsx": [1, SEARCH],
  "components/recordings/recordings-browser.tsx": [4, SEARCH],
  "components/search/document-search-panel.tsx": [1, SEARCH],
  "components/search/search-panel.tsx": [4, SEARCH],
  "components/transcription/copy-clip.tsx": [2, "from when until when something is copied"],
  "lib/places/calendar-event.ts": [1, SEARCH],
  "lib/places/inbox.tsx": [1, SEARCH],
  "lib/places/people.tsx": [1, SEARCH],
};

const NAME = "one name or address in a form that goes as it is saved";
const SETTING = "one value of a setting, in a form that goes or is emptied as it is saved";
/** Without a mark: what is typed there and not saved is not kept, and the page says so when it is asked. */
const SAID_NOT_TO_BE_KEPT: Record<string, [number, string]> = {
  "components/a2ui/saved/rename-form.tsx": [1, NAME],
  "components/a2ui/saved/save-form.tsx": [2, NAME],
  "components/account/account-setup-sheet.tsx": [1, SETTING],
  "components/agents/session-row-menu.tsx": [1, NAME],
  "components/chat/room-people/room-people.tsx": [1, NAME],
  "components/companion/companion-pinned.tsx": [1, NAME],
  "components/files/drive-writes.tsx": [2, NAME],
  "components/graph/graph-pane.tsx": [1, NAME],
  "components/graph/node-panel.tsx": [2, "a property's value, and a new node's title"],
  "components/graph-journey/inbox-drop-dialog.tsx": [2, NAME],
  "components/graph-journey/inbox-drop-google.tsx": [1, NAME],
  "components/graph-journey/journey-action-dialog.tsx": [2, NAME],
  "components/graph-journey/places/command-row.tsx": [1, NAME],
  "components/graph-journey/places/keep-search.tsx": [1, NAME],
  "components/graph-journey/places/place-stone.tsx": [1, "the place says who answers (`typed`)"],
  "components/graph-journey/topic-dialog.tsx": [2, "a tag and a number, made of the name again"],
  "components/graph-journey/water-inspector.tsx": [3, "a tag, a status and a property's value"],
  "components/keeperbook/shelf/name-dialog.tsx": [1, NAME],
  "components/notes/capture-settings.tsx": [1, "a tag that Settings shows and has no way to save"],
  "components/notes/media-block-panel.tsx": [3, "a marker's name and times"],
  "components/notes/properties-panel.tsx": [
    2,
    "a new property's name, and one more value of a list",
  ],
  "components/notes/space-editor.tsx": [5, SETTING],
  "components/notes/space-name-popover.tsx": [2, NAME],
  "components/rooms/room-view.tsx": [1, NAME],
  "components/settings/connection-form.tsx": [1, SETTING],
  "components/settings/left-out-section.tsx": [1, SETTING],
  "components/settings/model-providers-section.tsx": [2, SETTING],
  "components/settings/transcription-section.tsx": [3, SETTING],
  "components/transcription/transcript-viewer.tsx": [2, "a speaker's name"],
  "components/viewers/version-name.tsx": [1, NAME],
  "lib/places/inbox-intake.ts": [2, NAME],
  "lib/places/inbox.tsx": [1, NAME],
  "lib/places/recordings-create.ts": [1, NAME],
};

// ── How a field is found ─────────────────────────────────────────────────────────────────────

const FIELD =
  /<(?:textarea|Textarea|input|Input|InputGroupInput|InputGroupTextarea|CommandInput)(?=[\s/>])/g;
/** A text that is no field and is typed in all the same. */
const EDITED = /\scontentEditable(?=[\s=/>])(?!=\{false\}|="false")|HTML_PANE_/;
/** Not typed in. */
const NO_TEXT = /\stype="(?:checkbox|radio|file|range|color|hidden)"|\sreadOnly(?=\s|\/|>)/;
/** Says by itself that it asks for something. */
const ASKS = /^<CommandInput|\stype="search"|\srole="(?:combobox|searchbox)"/;

/** The tag that begins at `from`, over the braces and quotes in it. */
function tagAt(text: string, from: number): string {
  let depth = 0;
  for (let at = from; at < text.length; at += 1) {
    if (text[at] === "{") depth += 1;
    else if (text[at] === "}") depth -= 1;
    else if (text[at] === ">" && depth === 0 && text[at - 1] !== "=")
      return text.slice(from, at + 1);
  }
  return text.slice(from);
}

type Says = "editor" | "KEPT" | "SECRET" | "NOTHING_TO_KEEP" | "saves" | "asks" | "none";
function saysOf(tag: string): Says {
  // One field for several values, one of them a secret.
  if (/\{\.\.\.\(key === "secret" && SECRET\)\}/.test(tag)) return "SECRET";
  if (/\{\.\.\.kept\w*\.field\}/.test(tag)) return "editor";
  // Also where the field has to look whether it is so.
  const [, mark] =
    /\{\.\.\.(?:\(\w+ && (?=\w+\)))?(KEPT|SECRET|NOTHING_TO_KEEP)\)?\}/.exec(tag) ?? [];
  if (mark !== undefined) return mark as Says;
  if (/\{\.\.\.(?:SAVED_ON_LEAVING|savedWhen\()/.test(tag)) return "saves";
  return ASKS.test(tag) ? "asks" : "none";
}

/** Of a place's own field, `{ id, label, value, change, typed }`, which a stone draws: its mark. */
function placeFieldsOf(text: string): Says[] {
  return [...text.matchAll(/(?<![.\w])change: /g)].flatMap(({ index }) => {
    const from = text.lastIndexOf("id: ", index);
    // Its mark stands right after it, or before.
    const field = text.slice(from, index) + text.slice(index).split("\n", 2).join("\n");
    if (from < 0 || index - from > 400 || !/\blabel\b/.test(field) || !/value:/.test(field))
      return [];
    const [, mark = "none"] = /typed: (KEPT|NOTHING_TO_KEEP)/.exec(field) ?? [];
    return [mark as Says];
  });
}

/** The fields of a file: those drawn by React, those of a code editor or made by hand, and a place's own. */
const fieldsOf = (file: string): Says[] => fieldsIn(file, read(file));
function fieldsIn(file: string, source: string): Says[] {
  const text = source.replace(/(?<=^|[\s{])\/\*[\s\S]*?\*\/|^\s*\/\/.*$/gm, "");
  const ofPlaces = file.startsWith("lib/places/") ? placeFieldsOf(text) : [];
  const tagsOf = (tag: RegExp) => [...text.matchAll(tag)].map(({ index }) => tagAt(text, index));
  const drawn = file.endsWith(".tsx")
    ? [
        ...tagsOf(FIELD).filter((tag) => !NO_TEXT.test(tag)),
        ...tagsOf(/<[a-z]\w*(?=\s)/g).filter((tag) => EDITED.test(tag)),
      ]
    : [];
  // A code editor, or a field made without React, takes from here what a text field turns off.
  const editors = [
    ...text.matchAll(
      /\.\.\.NO_TEXT_SUBSTITUTION_ATTRIBUTES,\s*(?:\.\.\.(\w+))?|\(NO_TEXT_SUBSTITUTION_ATTRIBUTES\),/g,
    ),
  ].map(([, mark = "none"]) => mark as Says);
  // What stands in the ten lines after it says what it is.
  const made = [...text.matchAll(/createElement\("(?:input|textarea)"\);\n((?:.*\n){0,10})/g)]
    .filter(([, then]) => !/\.type = "(?:checkbox|radio|file|range|color)"/.test(then))
    .map(([, then]): Says => (then.includes("SAVED_ON_LEAVING") ? "saves" : "none"));
  return [...ofPlaces, ...drawn.map(saysOf), ...editors, ...made];
}

const FIELDS = new Map(sources().map((file) => [file, fieldsOf(file)]));
/** How many fields of each file say `what`. */
const count = (what: Says): Counts =>
  Object.fromEntries(
    [...FIELDS]
      .map(([file, says]) => [file, says.filter((one) => one === what).length] as const)
      .filter(([, n]) => n > 0),
  );
const numbers = (list: Record<string, [number, string]>): Counts =>
  Object.fromEntries(Object.entries(list).map(([file, [n]]) => [file, n]));

// ── The rules ────────────────────────────────────────────────────────────────────────────────

it("finds the fields at all", () => {
  expect([...FIELDS.values()].flat().length).toBeGreaterThan(130);
});

it("has a reason for every field that keeps nothing and says so", () => {
  expect(count("none")).toEqual({ ...numbers(SAID_NOT_TO_BE_KEPT), ...IN_A_KEPT_FORM });
});

it("has a reason for every field in which there is nothing to keep", () => {
  expect(count("NOTHING_TO_KEEP")).toEqual(numbers(NOTHING));
});

it("has a reason for every field that says by itself whether it is saved", () => {
  expect(count("saves")).toEqual(numbers(SAVES));
});

it("knows every secret by name", () => {
  const named: Counts = {};
  for (const one of SECRETS) {
    const [file] = one.split(": ");
    named[file] = (named[file] ?? 0) + 1;
  }
  expect(count("SECRET")).toEqual(named);
  // A password that is not marked is one all the same, and stands on the list too.
  for (const file of FIELDS.keys()) {
    if (/type="password"/.test(read(file))) expect(Object.keys(named), file).toContain(file);
  }
});

it("has somebody who registered behind every field that is called kept", () => {
  const { "components/recording/recording-meta-card.tsx": _, ...marked } = numbers(KEPT_BY);
  expect(count("KEPT")).toEqual(marked);
  for (const [file, [, by]] of Object.entries(KEPT_BY)) {
    const [where, what] = by.split(": ");
    expect(read(where), `${file} is kept by ${by}`).toContain(what);
  }
  for (const [file, says] of FIELDS) {
    if (says.includes("editor")) expect(read(file), file).toMatch(/\buseKeptField\(/);
  }
});

it("sees a field however it is made", () => {
  const says = (file: string, text: string) => fieldsIn(file, text);
  expect(says("a.tsx", "<p contentEditable={true} />")).toEqual(["none"]);
  expect(says("a.tsx", '<p contentEditable="plaintext-only" {...KEPT} />')).toEqual(["KEPT"]);
  expect(says("a.tsx", "<p contentEditable={false} />")).toEqual([]);
  expect(says("lib/places/a.tsx", "<Input value={a} />")).toEqual(["none"]);
  expect(
    says("a.ts", 'const it = document.createElement("textarea");\nroot.append(it);\n'),
  ).toEqual(["none"]);
  expect(says("a.ts", 'const box = createElement("input");\nbox.type = "checkbox";\n')).toEqual([]);
});

it("fails for a field that nobody decided on", () => {
  expect(saysOf(tagAt("<Input value={a} onChange={(e) => set(e.target.value)} />", 0))).toBe(
    "none",
  );
  expect(saysOf(tagAt("<Input {...kept.field} value={a} />", 0))).toBe("editor");
  expect(saysOf(tagAt('<input type="search" value={a} />', 0))).toBe("asks");
});
