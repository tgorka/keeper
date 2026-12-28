/**
 * Two walls around the A2UI renderer (A2UI/AD-11, A2UI/AD-13; E03-REQ-11, E03-REQ-22).
 *
 * - **The import boundary.** Only `src/components/a2ui/**` imports `@a2ui/*`, `lit`, `lit-html`,
 *   `lit-element`, `@lit/*` or `zod`. Everywhere else in `src/` and `dev/` — tests included — an
 *   import of one fails here, so the renderer stays one lazy chunk and keeper's initial chunks
 *   carry none of it (OKR-3; the build half is `bun run check:a2ui-chunks`).
 * - **The approval wall** (INV-3, C2). An agent-authored surface never reaches a parked approval:
 *   no file under `src/components/a2ui/**`, `src/lib/stores/a2ui*` or `src/lib/stores/a2ui/**`
 *   (tests aside) imports a
 *   module whose path, or a binding whose name, says "approv", nor names the approval commands
 *   `agent_session_approval_decide` and `agent_approval_always_allow` in a string. The same holds of a
 *   draft that waits to be sent, in Approvals and on the Drafts stone: its modules, and
 *   the commands that write, send, settle and delete one (all-in-river E03-REQ-04); and of the yes to
 *   the account's settings preview (`accountPreviewSet`, `account_preview_set`), which is a person's
 *   press too. And of the person's
 *   accounts: what asks before it signs out, forgets or deletes an archive, what does it, what hands out
 *   the setup link, verifies a device or turns incognito (all-in-river E04-REQ-03), what signs in, restores
 *   a key backup, pairs or revokes a device, and the palette's acts and the Settings dialog, which hold
 *   some of that. `client.ts` is named by its bindings alone: taken whole, by a namespace, by `export *`
 *   or by a dynamic import, it would hand every command on unseen. A click's one path is `a2ui.action_emit`.
 *
 * Read from the TypeScript syntax tree, as `feature-imports.test.ts` does, so formatting cannot
 * hide an edge: `import`/`import type`, `export … from`, `import("…")` and ``import(`…`)`` calls,
 * `import("…")` types, and every string literal. The walk is repeated rather than shared: that guard is story 124.3's, with its
 * own mutation tests.
 */
import { readdirSync, readFileSync, statSync } from "node:fs";
import { dirname, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import ts from "typescript";
import { describe, expect, it } from "vitest";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "../..");

const RENDERER = /^src\/components\/a2ui\//;
const RENDERER_ONLY = /^(@a2ui\/|lit(-html|-element)?($|\/)|@lit\/|zod($|\/))/;
/**
 * Approvals, and what reads, sends or changes a draft that waits, also on the Drafts stone of the map (all-in-river
 * E03-REQ-04): by the modules it lies in, and by the names its commands have in `client.ts`, whose module says nothing.
 * And the call that says yes to the account's settings preview.
 */
const APPROVAL =
  /approv|own-drafts|proposed-drafts|drafts-stone|open-draft|drafted|draft-writes|(messenger|places)\/drafts|^(load|save|keep|clear|mirror)Draft(Mirror)?$|^listPendingDrafts$|^accountPreviewSet$/i;
const APPROVAL_COMMANDS: ReadonlySet<string> = new Set([
  "agent_session_approval_decide",
  "agent_approval_always_allow",
  "approve_draft",
  "set_draft",
  "delete_draft",
  "messages.settle",
  "account_preview_set",
]);

/** What `stores/account` opens: the sheet that asks before a setup link is taken, and the one that asks for such a link. */
const OPENS = ["openSetup", "openEntry"];
/**
 * The person's accounts (all-in-river E04-REQ-03): the questions before one is signed out, forgotten or loses its archive, the acts that
 * open them, the store that opens a verification, what opens a setup, and by their names in `client.ts` the commands that carry them out, for all
 * accounts and for one.
 */
const ACCOUNT = new RegExp(
  [
    "account-(acts|dialogs|footer|section|setup-sheet|share-sheet)|accounts-in-options|keeper-account-dialog|use-sign-out",
    "command-palette/actions|settings/settings-dialog",
    // `stores/accounts`, `stores/account-status` and `stores/account` say who is signed in, and a surface may know that. What the last
    // of them opens is named below.
    "stores/verification(\\.ts)?$",
    `^(${[
      "signOut",
      "deleteAccountArchive",
      "account(SignIn|SignOut|Forget|Share|SetupConfirm)",
      ...OPENS,
      "login(Password|Oidc|Beeper)",
      "backup(Restore|SavedRecoveryKey)",
      "hq(DeviceRevoke|PairRedeem)",
      "incognitoSet\\w+",
      "dndSetGlobal",
      "verification(Accept|Confirm|Start\\w*)",
    ].join("|")})$`,
  ].join("|"),
);
/** `client.ts` under any spelling, and what stands for all it exports. */
const CLIENT = /(^|\/)ipc\/client(\.ts)?$/;
const WHOLE = "*";
const ACCOUNT_COMMANDS: ReadonlySet<string> = new Set([
  "sign_out",
  "delete_account_archive",
  ...OPENS,
  "account_sign_in",
  "account_sign_out",
  "account_forget",
  "account_share",
  "account_setup_confirm",
  "incognito_set_global",
  "incognito_set_account",
  "incognito_set_chat",
  "dnd_set_global",
  "verification_accept",
  "verification_confirm",
  "verification_start",
  "verification_start_sas",
]);

/** What no surface of an agent's may reach: by a module's or a binding's name, and by a command's. */
const WALLS = [
  { names: APPROVAL, commands: APPROVAL_COMMANDS, what: "approvals" },
  { names: ACCOUNT, commands: ACCOUNT_COMMANDS, what: "the person's accounts" },
] as const;

function walk(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    if (name === "node_modules") {
      return [];
    }
    return statSync(path).isDirectory() ? walk(path) : [path];
  });
}

let cached: ReadonlyMap<string, string> | null = null;

/** Every `.ts`/`.tsx` under `src/` and `dev/`, relative to the repository, with its text. */
function tree(): Map<string, string> {
  if (cached === null) {
    const files = new Map<string, string>();
    for (const top of ["src", "dev"]) {
      for (const path of walk(join(ROOT, top))) {
        const rel = relative(ROOT, path).split("\\").join("/");
        if (/\.(ts|tsx)$/.test(rel)) {
          files.set(rel, readFileSync(path, "utf8"));
        }
      }
    }
    cached = files;
  }
  return new Map(cached);
}

interface Found {
  line: number;
  specifier?: string;
  names: string[];
  literal?: string;
}

const scans = new Map<string, Found[]>();

/** {@link parse}, once per file text: the mutation cases change one file of the tree. */
function scan(file: string, text: string): Found[] {
  const key = `${file}\u0000${text}`;
  let found = scans.get(key);
  if (found === undefined) {
    found = parse(file, text);
    scans.set(key, found);
  }
  return found;
}

/** The module edges (with their imported names) and string literals of one file. */
function parse(file: string, text: string): Found[] {
  const source = ts.createSourceFile(file, text, ts.ScriptTarget.Latest, true);
  const found: Found[] = [];
  const lineOf = (node: ts.Node) =>
    source.getLineAndCharacterOfPosition(node.getStart(source)).line + 1;
  const namesOf = (node: ts.ImportDeclaration | ts.ExportDeclaration): string[] => {
    const names: string[] = [];
    if (ts.isImportDeclaration(node)) {
      const clause = node.importClause;
      if (clause?.name) {
        names.push(clause.name.text);
      }
      const bindings = clause?.namedBindings;
      if (bindings && ts.isNamespaceImport(bindings)) {
        names.push(bindings.name.text);
      } else if (bindings) {
        for (const element of bindings.elements) {
          names.push(element.name.text, element.propertyName?.getText(source) ?? "");
        }
      }
      if (bindings && ts.isNamespaceImport(bindings)) {
        names.push(WHOLE);
      }
    } else if (node.exportClause === undefined || ts.isNamespaceExport(node.exportClause)) {
      names.push(WHOLE);
    } else if (node.exportClause && ts.isNamedExports(node.exportClause)) {
      for (const element of node.exportClause.elements) {
        names.push(element.name.text, element.propertyName?.getText(source) ?? "");
      }
    }
    return names.filter((name) => name !== "");
  };
  const visit = (node: ts.Node) => {
    if (
      (ts.isImportDeclaration(node) || ts.isExportDeclaration(node)) &&
      node.moduleSpecifier !== undefined &&
      ts.isStringLiteral(node.moduleSpecifier)
    ) {
      found.push({
        line: lineOf(node),
        specifier: node.moduleSpecifier.text,
        names: namesOf(node),
      });
    } else if (
      ts.isCallExpression(node) &&
      node.expression.kind === ts.SyntaxKind.ImportKeyword &&
      node.arguments[0] !== undefined &&
      ts.isStringLiteralLike(node.arguments[0])
    ) {
      found.push({ line: lineOf(node), specifier: node.arguments[0].text, names: [WHOLE] });
    } else if (
      ts.isImportTypeNode(node) &&
      ts.isLiteralTypeNode(node.argument) &&
      ts.isStringLiteral(node.argument.literal)
    ) {
      found.push({ line: lineOf(node), specifier: node.argument.literal.text, names: [] });
    } else if (ts.isIdentifier(node) && OPENS.includes(node.text)) {
      // They are no import: the store that has them is read for who is signed in.
      found.push({ line: lineOf(node), names: [node.text] });
    } else if (ts.isStringLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node)) {
      found.push({ line: lineOf(node), names: [], literal: node.text });
    }
    ts.forEachChild(node, visit);
  };
  visit(source);
  return found;
}

/** Files outside the renderer that import a renderer-only package. */
function boundaryViolations(files: ReadonlyMap<string, string>): string[] {
  return [...files]
    .filter(([file]) => !RENDERER.test(file))
    .flatMap(([file, text]) =>
      scan(file, text)
        .filter((edge) => edge.specifier !== undefined && RENDERER_ONLY.test(edge.specifier))
        .map(
          (edge) =>
            `${file}:${edge.line} imports ${edge.specifier}: only src/components/a2ui/** may (A2UI/AD-13)`,
        ),
    );
}

/** The files the approval wall guards. */
function walled(file: string): boolean {
  return (
    (RENDERER.test(file) ||
      /^src\/lib\/stores\/a2ui([^/]*$|\/)/.test(file) ||
      /^src\/hooks\/use-a2ui[^/]*$/.test(file) ||
      /^src\/lib\/ipc\/a2ui[^/]*$/.test(file) ||
      // The journey's agent slots host agent surfaces outside the renderer (RJ/AD-7).
      file === "src/components/graph-journey/agent-slot.tsx") &&
    !/\.test\.(ts|tsx)$/.test(file)
  );
}

function approvalViolations(files: ReadonlyMap<string, string>): string[] {
  return [...files]
    .filter(([file]) => walled(file))
    .flatMap(([file, text]) =>
      scan(file, text).flatMap((found) => {
        const at = `${file}:${found.line}`;
        const { specifier = "" } = found;
        // A path beside the file is the module it leads to, as the other spelling is.
        const module = specifier.startsWith(".") ? join(dirname(file), specifier) : specifier;
        if (CLIENT.test(module) && found.names.includes(WHOLE)) {
          return [`${at} takes ${found.specifier} whole: an A2UI surface names what it calls`];
        }
        for (const { names, commands, what } of WALLS) {
          if (names.test(module)) {
            return [`${at} imports ${found.specifier}: an A2UI surface never reaches ${what}`];
          }
          const name = found.names.find((candidate) => names.test(candidate));
          if (name !== undefined) {
            return [`${at} imports ${name}: an A2UI surface never reaches ${what}`];
          }
          if (found.literal !== undefined && commands.has(found.literal)) {
            return [`${at} names ${found.literal}: an A2UI surface never invokes ${what}`];
          }
        }
        return [];
      }),
    );
}

/** The real tree with one more file, in memory only. */
function withFile(file: string, text: string): Map<string, string> {
  const files = tree();
  files.set(file, text);
  return files;
}

/** The real tree with one file's text changed in memory: a mutation the disk never sees. */
function mutated(file: string, line: string): Map<string, string> {
  const files = tree();
  const text = files.get(file);
  if (text === undefined) {
    throw new Error(`${file} is not in the scanned tree`);
  }
  files.set(file, `${line}\n${text}`);
  return files;
}

const CATALOG = "src/components/a2ui/catalog.tsx";
const MIRROR = "src/lib/stores/a2ui-mirror.ts";

describe("E03-REQ-11: only src/components/a2ui/** imports @a2ui, lit and zod", () => {
  it("passes on the tree", () => {
    expect(boundaryViolations(tree())).toEqual([]);
  }, 60_000);

  it("sees the tree (a guard against a vacuous pass)", () => {
    const files = tree();
    expect(files.size).toBeGreaterThan(500);
    expect([...files.keys()].filter((file) => !RENDERER.test(file)).length).toBeGreaterThan(500);
    const catalogEdges = scan(CATALOG, files.get(CATALOG) ?? "").map((edge) => edge.specifier);
    expect(catalogEdges).toContain("@a2ui/react");
    expect(files.has("dev/probe/a2ui.tsx")).toBe(true);
  });

  it.each([
    ["src/main.tsx", 'import "@a2ui/react";', "@a2ui/react"],
    ["src/main.tsx", 'import { html } from "lit";', "lit"],
    ["src/main.tsx", 'import { z } from "zod";', "zod"],
    [MIRROR, 'import type { SurfaceModel } from "@a2ui/web_core";', "@a2ui/web_core"],
    [
      MIRROR,
      'export { LitElement } from "lit-element/lit-element.js";',
      "lit-element/lit-element.js",
    ],
    [MIRROR, 'const ctx = () => import("@lit/context");', "@lit/context"],
    ["dev/probe/a2ui.tsx", 'import { html } from "lit-html";', "lit-html"],
    ["dev/probe/a2ui.tsx", 'import type { ZodType } from "zod/v4";', "zod/v4"],
  ])("fails when %s gains %s, naming file and line", (file, line, specifier) => {
    expect(boundaryViolations(mutated(file, line))).toEqual([
      `${file}:1 imports ${specifier}: only src/components/a2ui/** may (A2UI/AD-13)`,
    ]);
  });

  it("fails on a dynamic import written as a template literal", () => {
    expect(boundaryViolations(mutated(MIRROR, "const r = () => import(`@a2ui/react`);"))).toEqual([
      `${MIRROR}:1 imports @a2ui/react: only src/components/a2ui/** may (A2UI/AD-13)`,
    ]);
  });

  it("does not read a module named like lit but not lit as one", () => {
    expect(boundaryViolations(mutated(MIRROR, 'import "literal-thing";'))).toEqual([]);
  });
});

describe("E03-REQ-22: the A2UI renderer never reaches approvals (INV-3, C2)", () => {
  it("passes on the tree", () => {
    expect(approvalViolations(tree())).toEqual([]);
  });

  it("sees the renderer and the mirror (a guard against a vacuous pass)", () => {
    const seen = [...tree().keys()].filter(walled);
    expect(seen).toContain(CATALOG);
    expect(seen).toContain(MIRROR);
    expect(seen).toContain("src/components/a2ui/surface-session.ts");
    expect(seen.some((file) => file.endsWith(".test.tsx") || file.endsWith(".test.ts"))).toBe(
      false,
    );
  });

  it.each([
    [
      CATALOG,
      'import { ApprovalCard } from "@/components/agents/approval-card";',
      "imports @/components/agents/approval-card",
    ],
    [
      CATALOG,
      'import type { ApprovalCardProps } from "@/components/agents/approval-card";',
      "imports @/components/agents/approval-card",
    ],
    [
      MIRROR,
      'import { agentSessionApprovalDecide } from "@/lib/ipc/client";',
      "imports agentSessionApprovalDecide",
    ],
    [
      MIRROR,
      'import { agentSessionApprovalDecide as decide } from "@/lib/ipc/client";',
      "imports agentSessionApprovalDecide",
    ],
    [
      MIRROR,
      'export { agentSessionApprovalDecide } from "@/lib/ipc/client";',
      "imports agentSessionApprovalDecide",
    ],
    [
      MIRROR,
      'const decide = () => import("@/lib/stores/agent-approvals");',
      "imports @/lib/stores/agent-approvals",
    ],
    [
      MIRROR,
      'void invoke("agent_session_approval_decide", {});',
      "names agent_session_approval_decide",
    ],
    [
      CATALOG,
      "const command = `agent_approval_always_allow`;",
      "names agent_approval_always_allow",
    ],
    [CATALOG, 'import { accountPreviewSet } from "@/lib/ipc/client";', "imports accountPreviewSet"],
    [MIRROR, 'void invoke("account_preview_set", { on: true });', "names account_preview_set"],
    [
      MIRROR,
      "const decide = () => import(`@/lib/stores/agent-approvals`);",
      "imports @/lib/stores/agent-approvals",
    ],
    [
      CATALOG,
      'import { DraftsStoneBody } from "@/components/approval/drafts-stone-body";',
      "imports @/components/approval/drafts-stone-body",
    ],
    [
      MIRROR,
      'import { sendDrafted } from "@/lib/stores/proposed-drafts";',
      "imports @/lib/stores/proposed-drafts",
    ],
    [
      MIRROR,
      'const stone = () => import("@/lib/stores/drafts-stone");',
      "imports @/lib/stores/drafts-stone",
    ],
    [CATALOG, 'import { openDraft } from "@/lib/open-draft";', "imports @/lib/open-draft"],
    [MIRROR, 'import { saveDraft } from "@/lib/ipc/client";', "imports saveDraft"],
    [CATALOG, 'import { listPendingDrafts } from "@/lib/ipc/client";', "imports listPendingDrafts"],
    [MIRROR, 'void invoke("approve_draft", {});', "names approve_draft"],
    [MIRROR, 'void call("messages.settle", {});', "names messages.settle"],
    [MIRROR, 'void invoke("set_draft", {});', "names set_draft"],
    [MIRROR, 'void invoke("delete_draft", {});', "names delete_draft"],
    [CATALOG, 'import { DraftsPlace } from "@/lib/places/drafts";', "imports @/lib/places/drafts"],
    [CATALOG, 'import { saveDraft } from "@/lib/draft-writes";', "imports @/lib/draft-writes"],
    // The person's accounts (all-in-river E04-REQ-03).
    [CATALOG, 'import { signOutAct } from "@/lib/account-acts";', "imports @/lib/account-acts"],
    [
      MIRROR,
      'import { accountDialogsStore } from "@/lib/stores/account-dialogs";',
      "imports @/lib/stores/account-dialogs",
    ],
    [
      CATALOG,
      'const rows = () => import("@/lib/contributions/accounts-in-options");',
      "imports @/lib/contributions/accounts-in-options",
    ],
    [MIRROR, 'import { useSignOut } from "@/hooks/use-sign-out";', "imports @/hooks/use-sign-out"],
    [MIRROR, 'import { signOut } from "@/lib/ipc/client";', "imports signOut"],
    [
      MIRROR,
      'import { deleteAccountArchive as go } from "@/lib/ipc/client";',
      "imports deleteAccountArchive",
    ],
    [CATALOG, 'import { accountForget } from "@/lib/ipc/client";', "imports accountForget"],
    [
      CATALOG,
      'import { incognitoSetGlobal } from "@/lib/ipc/client";',
      "imports incognitoSetGlobal",
    ],
    [
      CATALOG,
      'import { dispatchPaletteAction } from "@/components/command-palette/actions";',
      "imports @/components/command-palette/actions",
    ],
    [
      CATALOG,
      'const all = () => import("@/components/settings/settings-dialog");',
      "imports @/components/settings/settings-dialog",
    ],
    [
      MIRROR,
      'import { verificationStore } from "@/lib/stores/verification";',
      "imports @/lib/stores/verification",
    ],
    [
      MIRROR,
      "const ask = (link: string) => accountStore.getState().openSetup(link);",
      "imports openSetup",
    ],
    [CATALOG, "const { openEntry } = accountStore.getState();", "imports openEntry"],
    [MIRROR, 'const ask = accountStore.getState()["openSetup"];', "names openSetup"],
    [MIRROR, 'import { loginPassword } from "@/lib/ipc/client";', "imports loginPassword"],
    [MIRROR, 'import { loginOidc } from "@/lib/ipc/client";', "imports loginOidc"],
    [MIRROR, 'import { loginBeeper } from "@/lib/ipc/client";', "imports loginBeeper"],
    [CATALOG, 'import { backupRestore } from "@/lib/ipc/client";', "imports backupRestore"],
    [
      CATALOG,
      'import { backupSavedRecoveryKey } from "@/lib/ipc/client";',
      "imports backupSavedRecoveryKey",
    ],
    [MIRROR, 'import { hqDeviceRevoke } from "@/lib/ipc/client";', "imports hqDeviceRevoke"],
    [MIRROR, 'import { hqPairRedeem } from "@/lib/ipc/client";', "imports hqPairRedeem"],
    // All of the client at once names nothing, and so hides what is called.
    [MIRROR, 'import * as ipc from "@/lib/ipc/client";', "takes @/lib/ipc/client whole"],
    [MIRROR, 'export * from "@/lib/ipc/client";', "takes @/lib/ipc/client whole"],
    [MIRROR, 'export * as ipc from "../ipc/client";', "takes ../ipc/client whole"],
    [CATALOG, 'const ipc = () => import("@/lib/ipc/client");', "takes @/lib/ipc/client whole"],
    [
      CATALOG,
      "const ipc = () => import(`@/lib/ipc/client.ts`);",
      "takes @/lib/ipc/client.ts whole",
    ],
    [MIRROR, 'void invoke("sign_out", {});', "names sign_out"],
    [MIRROR, 'void invoke("account_forget", {});', "names account_forget"],
    [MIRROR, 'void invoke("delete_account_archive", {});', "names delete_account_archive"],
    [MIRROR, 'void invoke("incognito_set_account", {});', "names incognito_set_account"],
  ])("fails when %s gains %s", (file, line, what) => {
    const violations = approvalViolations(mutated(file, line));
    expect(violations).toHaveLength(1);
    expect(violations[0]).toContain(`${file}:1 ${what}`);
  });

  it("lets a surface know who is signed in, and name one command of the client", () => {
    for (const line of [
      'import { useAccountsStore } from "@/lib/stores/accounts";',
      'import { useAccountStatus } from "@/lib/stores/account-status";',
      'import { accountStore } from "@/lib/stores/account";',
      'import { a2uiActionEmit } from "@/lib/ipc/client";',
    ])
      expect(approvalViolations(mutated(MIRROR, line)), line).toEqual([]);
  });

  it("lets a panel's typed text be asked for as keeper closes, by a module that reaches nothing", () => {
    const files = tree();
    const asked = "src/lib/work-at-close.ts";
    const app = "src/lib/stores/a2ui-app.ts";
    const edges = (file: string) =>
      scan(file, files.get(file) ?? "").flatMap((found) => found.specifier ?? []);
    expect(edges(app)).toContain("@/lib/work-at-close");
    expect(files.has(asked)).toBe(true);
    expect(edges(asked)).toEqual([]);
  });

  it("guards the a2ui hooks and ipc helpers too (review (Neon) minor 4)", () => {
    const seen = [...tree().keys()].filter(walled);
    expect(seen).toContain("src/hooks/use-a2ui-surfaces.ts");
    expect(seen).toContain("src/lib/ipc/a2ui-call-error.ts");
    expect(walled("src/lib/ipc/client.ts")).toBe(false);
    const violations = approvalViolations(
      mutated(
        "src/hooks/use-a2ui-surfaces.ts",
        'import { agentSessionApprovalDecide } from "@/lib/ipc/client";',
      ),
    );
    expect(violations).toHaveLength(1);
  });

  it("guards the journey's agent slot host (Neon review)", () => {
    const host = "src/components/graph-journey/agent-slot.tsx";
    expect([...tree().keys()].filter(walled)).toContain(host);
    expect(walled("src/components/graph-journey/agent-slot.test.tsx")).toBe(false);
    const violations = approvalViolations(
      mutated(host, 'import { agentSessionApprovalDecide } from "@/lib/ipc/client";'),
    );
    expect(violations).toHaveLength(1);
  });

  it("guards a module under src/lib/stores/a2ui/, and still not its tests", () => {
    const nested = "src/lib/stores/a2ui/actions.ts";
    expect(walled(nested)).toBe(true);
    expect(walled("src/lib/stores/a2ui/actions.test.ts")).toBe(false);
    const violations = approvalViolations(
      withFile(nested, 'import { ApprovalCard } from "@/components/agents/approval-card";\n'),
    );
    expect(violations).toEqual([
      `${nested}:1 imports @/components/agents/approval-card: an A2UI surface never reaches approvals`,
    ]);
  });
});
