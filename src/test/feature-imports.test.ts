/**
 * No feature reaches into another feature's components (story 124.3, MA-G12).
 *
 * A feature directory is the first path segment under `src/components/` —
 * `notes`, `files`, `layout`, `agents`, … — every one but `ui` (shadcn's, which
 * takes no business logic). An edge from one feature into another is one of:
 *
 * - a **fill through the registry**: the place is a slot its host declares, and
 *   the other feature fills it from `src/lib/contributions/` (the composition
 *   root, not scanned); or
 * - a **public entry**: a shared component any feature may use, declared in
 *   {@link PUBLIC_ENTRIES} with its reason; or
 * - an **allow-listed** edge that existed when this guard landed
 *   (`feature-imports.allowed.ts`), each a deferred item rather than a silent
 *   pass. The list only shrinks: an entry whose edge is gone fails here until
 *   its line is removed, and a line added later carries a reason comment.
 *
 * Edges are read from the TypeScript syntax tree (the `no-silent-catch.test.ts`
 * idiom, so formatting cannot hide one): `import` and `import type`
 * declarations, `export … from`, `import("…")` calls and `import("…")` types —
 * not a doc comment's `{@link import(…)}`. Specifiers `@/components/<dir>/…`
 * and relative paths are normalised to `<dir>/<rest>` without extension.
 *
 * Scanned: every `.ts`/`.tsx` under `src/components/` except `ui/**` and tests.
 * `layout/` is one directory, so edges inside it — the Files, Sync and Tasks
 * panes it still holds — are invisible here until DW-E124-4 moves them out.
 */
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import ts from "typescript";
import { describe, expect, it } from "vitest";
import { ALLOWED } from "./feature-imports.allowed";

const COMPONENTS = resolve(dirname(fileURLToPath(import.meta.url)), "../components");

/**
 * Modules any feature may import: shared components, not contributions. Each
 * entry says why. Adding one is a review decision.
 */
const PUBLIC_ENTRIES: Readonly<Record<string, string>> = {
  "account/account-dialogs":
    "the questions about an account, which the shell mounts once for whoever asks: the menu and Options of the map (all-in-river story 4.2)",
  "layout/pane-header": "the header every pane and panel composes its row into (AD-104)",
  "layout/fold-strip": "the folded strip every surface column and panel shares",
  "layout/surface-column": "the foldable, resizable column every surface is built from",
  "layout/sidebar-group": "the shell's grouped list, reused by every list surface",
  "layout/priority-actions": "the shell's overflow planner for header actions",
  "layout/phone-header": "the phone tier's header, composed by every phone surface",
  "layout/list-fold":
    "the one fold for a list that can outgrow its card, under the global folded/unfolded sizes",
  "layout/sync-status-mark": "the one mark for a file's sync state, wherever a file is listed",
  "sync/conflict-copies": "the sync feature's published wording and constants for conflict copies",
  coming:
    "what says that something is on its way, or was not read: one sign after one time for whatever loads late (D-123, all-in-river story 4.5)",
  "context-view/share-selection":
    "the shared consent and selection controls for paired Atlas, Journey and Notes views",
  "a2ui/lazy-surface":
    "the A2UI renderer's one lazy door: a host draws an agent surface through it, never the renderer",
  "a2ui/node-ref-context":
    "the resolver a host of keeper:graph/v1 surfaces provides: keeper's facts for a node link",
  "a2ui/node-ref-resolver":
    "keeper's resolver of node links under the wire's reach, which every host of graph surfaces builds",
  "a2ui/a2ui-panel": "an agent surface's chrome words (its badge), shared by every host",
  "a2ui/surface-host":
    "keeper's bar at an agent's panel and the frame it stands in, the same in every host (D-125)",
  "agents/agent-answer":
    "the one renderer for agent-authored Markdown: no HTML, no image, no clickable link",
  "chat/composer": "the one composer: agents reuse the whole of it on purpose",
  "chat/bubble": "a chat message's bubble, shared by every timeline",
  "chat/RoomAvatar": "a room's avatar, shared by every list that names a room",
  "chat/room-links/room-links":
    "the sessions of the open room (D-53): the slot under the head every window that shows a room has",
  "chat/room-people/room-people":
    "the people of the open room (D-53): the slot in the details beside every window's conversation",
  "notes/note-editor":
    "the one editor: quick capture mounts it so there are not two (G2 §4.6); its title rule with it",
  "recording/lid-question":
    "what is asked before any start of a recording while a closed lid silences the microphone: every view with a Start asks the same",
  "graph/entry-node-button":
    "a drive entry's way into its graph node, mounted by every Files listing row",
  "graph-journey/places/contract":
    "what a place gives the map and is given by it, types alone: a face its feature draws is written to them (D-122)",
  "graph-journey/ask-about":
    "the one way a conversation is begun about something with a link, its words and its refusals (D-122): a saved state of an agent's panel asks by it as well",
  "graph/note-graph-panel": "a note's node on its drive, the Graph tab the note editor mounts",
  "tags/tag-match": "the tag matching rule every tag filter applies",
  "tags/tag-vocabulary-input": "the tag input every tagged surface offers",
  "slash-menu/slash-menu": "the slash menu the composer and the editor share",
  "slash-menu/slash-menu-list": "the slash menu's list, shared with its inline form",
  "slash-menu/inline-slash-list": "the inline slash list the composer uses",
  "files/outside-conflict":
    "the two texts of a file changed on two sides and the choice between them (D-95): the map's viewer shows the same as Sync",
  "files/held-files":
    "what a drive has to check after the computer stopped, and the choice: Sync's card shows the same as Files",
  "files/unreadable-drafts":
    "damaged live drafts and set-aside copies keeper cannot read (story 0.9): shared by Sync's cards, Files' drive cards, and live file editors",
  "viewers/compared-words":
    "what the one comparison calls two texts of which neither is newer (D-95)",
  "viewers/file-versions":
    "the one comparison of two texts by line (D-81), which a conflict of two sides is drawn by too",
  "viewers/version-body": "one version of a file, whole and read only, in the viewer the file has",
  "viewers/html-view":
    "the one HTML allowlist and link rule: the river's leaf viewer reads a clicked link through it again before it acts",
  "home/home-choices":
    "what Home lets a person choose, drawn by Home and by the Settings stone of the map (D-123): one component, so that the two never say it otherwise",
  "keeperbook/river/page-mark":
    "a Keeperbook page's icon and its PAGE in a row of the map, beside every other file's (story 3.4)",
  "keeperbook/river/river-parts":
    "the lazy doors to what Keeperbook draws on the map; the map names their types, keeper's shell brings them (story 3.4)",
  "viewers/live/live-colors":
    "each person's one colour in a live file: the bar of an open file on the map shows them as their cursor does (D-115)",
  "viewers/live/live-file":
    "the one lazy door to a text file several people edit at once (CV/AD-12, story 6.6)",
  "viewers/markdown-preview": "the one Markdown renderer",
  "viewers/raw-rendered-view":
    "a file's raw and rendered views over bytes its host read: the river's leaf viewer shows a read-only root's text in it, read-only",
  "viewers/source-card":
    "the one card for an address outside keeper (D-83): the map's inspector and the frame over the map draw it",
  "viewers/text-file-frame": "the frame every text file viewer draws its row in",
  "viewers/text-file-viewer": "the text file viewer the reader and the panels share",
  "viewers/text-viewer": "the plain text renderer",
  "viewers/use-text-file": "the one read-and-save loop for a text file",
  "viewers/view-mode": "the read/edit mode every viewer shares",
  "viewers/with-versions":
    "a file beside the one list of its versions (D-81): the map, the Files view and a drive's note show the same",
  "viewers/comments/comments-panel":
    "the reusable passage-comments list and draft formatter (CV/AD-9, epic-open-and-read story 1.4/1.5), lazily loaded beside the leaf viewer",
  "voice/dictation-mic":
    "the one Linux local dictation button and cursor insertion helper (CV/AD-14, story 2.7), shared by companion chat and the river bar /nixi draft",
  "workspace/file-workspace":
    "the full-frame file workspace with a docked right-hand chat slot (CV/AD-8, epic-open-and-read story 1.3/1.5), hosted over the river map",
  "workspace/open-file-workspace":
    "the lazy in-app file workspace host docking a conversation beside the open file (CV/AD-8, story 1.5)",
  "workspace/river-talk":
    "the conversation beside the stone, which the shell brings to the map: its props alone are read there",
  "workspace/workspace-prefs":
    "the one key that folds a docked conversation, the same beside a file and on the map",
  "companion-chat/lazy":
    "the lazy chunk door for the companion chat view over AG-UI (CV/AD-3, story 2.4/1.5)",
  "rooms/room-view":
    "the dockable domain room view (CV/AD-10, stories 6.3 & 6.7), docked beside open files in FileRoomsAside",
  "rooms/create-room-form":
    "the domain room creation form (CV/AD-10, stories 6.3 & 6.7), reused when starting a room beside an open file",
};

/** One crossing edge: where it is written, and the module it reaches. */
interface Edge {
  /** The importing file, relative to `src/components/`. */
  file: string;
  line: number;
  /** `<dir>/<rest>`, without extension. */
  module: string;
}

/** `<dir>` of a path relative to `src/components/`; `""` for a top-level file. */
function featureOf(rel: string): string {
  const at = rel.indexOf("/");
  return at === -1 ? "" : rel.slice(0, at);
}

function scanned(rel: string): boolean {
  return /\.(ts|tsx)$/.test(rel) && !/\.test\.(ts|tsx)$/.test(rel) && !rel.startsWith("ui/");
}

function walk(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    return statSync(path).isDirectory() ? walk(path) : [path];
  });
}

/** Every scanned file, relative to `src/components/`, with its text. */
function tree(): Map<string, string> {
  const files = new Map<string, string>();
  for (const path of walk(COMPONENTS)) {
    const rel = relative(COMPONENTS, path).split("\\").join("/");
    if (scanned(rel)) {
      files.set(rel, readFileSync(path, "utf8"));
    }
  }
  return files;
}

/** `<dir>/<rest>` for a specifier into `src/components/`, or `null` for anything else. */
function normalise(file: string, specifier: string): string | null {
  let rel: string;
  if (specifier.startsWith("@/components/")) {
    rel = specifier.slice("@/components/".length);
  } else if (specifier.startsWith(".")) {
    rel = relative(COMPONENTS, resolve(COMPONENTS, dirname(file), specifier))
      .split("\\")
      .join("/");
    if (rel.startsWith("..")) {
      return null;
    }
  } else {
    return null;
  }
  return rel.replace(/\.(ts|tsx|js|jsx)$/, "");
}

/** The edges `file` writes into `src/components/`, read from its syntax tree. */
function edgesOf(file: string, text: string): Edge[] {
  const source = ts.createSourceFile(file, text, ts.ScriptTarget.Latest, true);
  const edges: Edge[] = [];
  const add = (node: ts.Node, literal: ts.StringLiteral) => {
    const module = normalise(file, literal.text);
    if (module !== null) {
      const line = source.getLineAndCharacterOfPosition(node.getStart(source)).line + 1;
      edges.push({ file, line, module });
    }
  };
  const visit = (node: ts.Node) => {
    if (
      (ts.isImportDeclaration(node) || ts.isExportDeclaration(node)) &&
      node.moduleSpecifier !== undefined &&
      ts.isStringLiteral(node.moduleSpecifier)
    ) {
      add(node, node.moduleSpecifier);
    } else if (
      ts.isCallExpression(node) &&
      node.expression.kind === ts.SyntaxKind.ImportKeyword &&
      node.arguments[0] !== undefined &&
      ts.isStringLiteral(node.arguments[0])
    ) {
      add(node, node.arguments[0]);
    } else if (
      ts.isImportTypeNode(node) &&
      ts.isLiteralTypeNode(node.argument) &&
      ts.isStringLiteral(node.argument.literal)
    ) {
      add(node, node.argument.literal);
    }
    ts.forEachChild(node, visit);
  };
  visit(source);
  return edges;
}

/** Edges into another feature directory (not `ui`) that no public entry covers. */
function crossingEdges(files: ReadonlyMap<string, string>): Edge[] {
  return [...files].flatMap(([file, text]) =>
    edgesOf(file, text).filter((edge) => {
      const target = featureOf(edge.module);
      return (
        target !== featureOf(file) && target !== "ui" && PUBLIC_ENTRIES[edge.module] === undefined
      );
    }),
  );
}

const pair = (edge: Edge) => `${edge.file} -> ${edge.module}`;

/** What the guard says about one tree: violations, and allow-list lines whose edge is gone. */
function check(files: ReadonlyMap<string, string>, allowed: readonly string[] = ALLOWED) {
  const crossing = crossingEdges(files);
  const allowedSet = new Set(allowed);
  const violations = crossing
    .filter((edge) => !allowedSet.has(pair(edge)))
    .map(
      (edge) =>
        `${edge.file}:${edge.line} imports ${edge.module} from another feature. ` +
        "Fill a slot its host declares through src/lib/contributions/, or declare the module " +
        `a public entry with its reason in PUBLIC_ENTRIES. (allow-list line: "${pair(edge)}")`,
    );
  const present = new Set(crossing.map(pair));
  const stale = allowed
    .filter((line) => !present.has(line))
    .map((line) => `"${line}" no longer exists: remove it from feature-imports.allowed.ts`);
  return { violations, stale };
}

/** The real tree with one file's text changed in memory: a mutation the disk never sees. */
function mutated(file: string, change: (text: string) => string): Map<string, string> {
  const files = tree();
  const text = files.get(file);
  if (text === undefined) {
    throw new Error(`${file} is not in the scanned tree`);
  }
  files.set(file, change(text));
  return files;
}

const FILES_PANE = "layout/files-pane.tsx";
const PLANTED = "notes/attach-to-note-dialog";
const prepend = (line: string) => (text: string) => `${line}\n${text}`;

describe("no feature imports another's components (124.3, MA-G12)", () => {
  it("passes on the tree, with no stale allow-list line", () => {
    expect(check(tree())).toEqual({ violations: [], stale: [] });
  }, 60_000);

  it("declares only public entries that exist", () => {
    const missing = Object.keys(PUBLIC_ENTRIES).filter(
      (module) =>
        !existsSync(join(COMPONENTS, `${module}.ts`)) &&
        !existsSync(join(COMPONENTS, `${module}.tsx`)),
    );
    expect(missing).toEqual([]);
    expect(Object.keys(PUBLIC_ENTRIES)).toHaveLength(64);
  });

  it("keeps the allow-list sorted, unique, and free of the edges 124.3 removed", () => {
    expect([...ALLOWED]).toEqual([...new Set(ALLOWED)].sort());
    const removed = [
      "layout/panel-strip.tsx -> export/export-file-button",
      "layout/panel-strip.tsx -> notes/note-editor",
      "layout/files-pane.tsx -> notes/attach-to-note-dialog",
    ];
    expect(ALLOWED.filter((line) => removed.includes(line))).toEqual([]);
  });

  it.each([
    ["a plain import", `import { ATTACH_TO_NOTE_LABEL } from "@/components/${PLANTED}";`],
    ["an import type", `import type { AttachToNoteDialogProps } from "@/components/${PLANTED}";`],
    ["a relative import", `import { ATTACH_TO_NOTE_LABEL } from "../${PLANTED}";`],
    ["an export from", `export { ATTACH_TO_NOTE_LABEL } from "@/components/${PLANTED}";`],
    ["a dynamic import", `const dialog = () => import("@/components/${PLANTED}");`],
  ])("fails on %s planted in files-pane.tsx, naming file, line and module", (_, line) => {
    const { violations } = check(mutated(FILES_PANE, prepend(line)));
    expect(violations).toHaveLength(1);
    expect(violations[0]).toContain(`${FILES_PANE}:1 imports ${PLANTED} from another feature`);
  });

  it("does not read a doc comment's {@link import(…)} as an edge", () => {
    const comment = `/** See {@link import("@/components/${PLANTED}")}. */`;
    expect(check(mutated(FILES_PANE, prepend(comment))).violations).toEqual([]);
  });

  it("passes a public entry imported from another feature", () => {
    const line = 'import { deriveTitle } from "@/components/notes/note-editor";';
    expect(check(mutated("files/read-only-root.tsx", prepend(line)))).toEqual({
      violations: [],
      stale: [],
    });
  });

  it("fails when an allow-listed import is deleted, until its line is removed", () => {
    // A one-line import on the list, deleted outright.
    const module = "files/read-only-root";
    const line = `${FILES_PANE} -> ${module}`;
    expect(ALLOWED).toContain(line);
    const dropped = mutated(FILES_PANE, (text) =>
      text
        .split("\n")
        .filter((row) => !/^import .* from "@\/components\/files\/read-only-root";$/.test(row))
        .join("\n"),
    );
    const { stale } = check(dropped);
    expect(stale).toEqual([
      `"${line}" no longer exists: remove it from feature-imports.allowed.ts`,
    ]);
    expect(
      check(
        dropped,
        ALLOWED.filter((entry) => entry !== line),
      ).stale,
    ).toEqual([]);
  });

  it("sees the tree (a guard against a vacuous pass)", () => {
    const files = tree();
    expect(files.size).toBeGreaterThan(100);
    const seen = new Set([...files].flatMap(([file, text]) => edgesOf(file, text).map(pair)));
    for (const known of [
      "capture/capture-document.tsx -> notes/note-editor",
      "agents/session-view.tsx -> chat/composer",
    ]) {
      expect(seen, known).toContain(known);
    }
  });
});
