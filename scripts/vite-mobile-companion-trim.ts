/**
 * Mobile build-time exclusion for desktop-only Story 3.4 companion / Ask modules.
 *
 * Lives outside `src/` so `src/test/no-user-agent-gating.test.ts` stays untouched (no build flags
 * or platform sniffing inside `src/`). Completely inactive on desktop / default builds, so desktop
 * chunk graphs and `check:journey-chunks` remain identical byte for byte.
 *
 * Active only during `vite build` when `TAURI_ENV_PLATFORM` is `"android"` or `"ios"` (or when
 * passed an explicit mobile `platform` option in tests): replaces the desktop-only Story 3.4
 * composition and handoff modules with minimal no-op stubs carrying zero Ask /
 * "Conversations about this" UI copy, zero listeners/subscriptions, and zero
 * `companion.about_node` / `companion_inside_open` references.
 */
import type { Plugin } from "vite";

export const MOBILE_PLATFORMS = new Set(["android", "ios"]);

export function isMobileBuildPlatform(platform: string | undefined): boolean {
  return platform !== undefined && MOBILE_PLATFORMS.has(platform.trim().toLowerCase());
}

export interface MobileTrimStub {
  /** Repository-relative path of the desktop-only module replaced on mobile builds. */
  readonly file: string;
  /** Whether the module is expected to be resolved during a full mobile build. */
  readonly required: boolean;
  /** Minimal ESM no-op replacement containing zero desktop Story 3.4 UI strings or IPC ids. */
  readonly code: string;
}

export const MOBILE_COMPANION_STUBS: readonly MobileTrimStub[] = [
  {
    file: "src/lib/contributions/journey-companion-desktop.ts",
    required: true,
    code: [
      "export const companionShell = { open: async () => false };",
      "export const desktopConversation = undefined;",
      "export const detachedConversation = undefined;",
      "export const setSubjectLoaderForTest = () => {};",
      "",
    ].join("\n"),
  },
  {
    file: "src/components/agents-inside/node-conversations.tsx",
    required: false,
    code: [
      "export const ABOUT_COOLDOWN_MS = 0;",
      "export const ABOUT_BUSY_RETRY_MS = 0;",
      'export const ABOUT_EMPTY_TITLE = "";',
      'export const ABOUT_EMPTY_NOTE = "";',
      'export const ABOUT_OFFLINE_NOTE = "";',
      'export const ABOUT_PARTIAL_NOTE = "";',
      'export const ABOUT_OFF_NOTE = "";',
      'export const ABOUT_STALE_REFUSAL = "";',
      'export const ABOUT_OPEN_REFUSAL = "";',
      'export const ABOUT_VERIFY_REFUSAL = "";',
      "export function NodeConversations() { return null; }",
      "export default NodeConversations;",
      "",
    ].join("\n"),
  },
  {
    file: "src/lib/places/node-about.ts",
    required: false,
    code: [
      "export async function fetchAboutNode() { return { rows: [], partial: false, revision: 0, drivesRevision: 0 }; }",
      'export const aboutRowKey = () => "";',
      "export function readAboutCompanionSnapshot() {",
      "  return { enabled: false, connected: false, localEnvironmentId: null, activeLive: false, linkedAccessOn: false, activeRows: undefined, otherLive: false, otherRows: undefined };",
      "}",
      "export function prepareAboutRows() { return { rows: [], partial: false }; }",
      "export function canOpenVerifiedLiveRow() { return false; }",
      "",
    ].join("\n"),
  },
  {
    file: "src/components/graph-journey/ask-gate.ts",
    required: true,
    code: [
      'export const ASK_ABOUT = "";',
      'export const ASK_ABOUT_FILE = "";',
      'export const ABOUT_SECTION_TITLE = "";',
      'export const ASK_HANDOFF_NAME = "";',
      "export const ASKS_WITHIN_MS = 0;",
      "export const canAskAbout = () => false;",
      "export const useCanAskAbout = () => false;",
      'export const askAboutHint = () => "";',
      "export const nextAskActionId = () => 0;",
      "export const isAskingAbout = () => false;",
      "export const ownsAskToken = () => false;",
      "export const claimAskToken = () => null;",
      "export const releaseAskToken = () => {};",
      "export const resetAskAboutForTest = () => {};",
      "",
    ].join("\n"),
  },
  {
    file: "src/components/graph-journey/ask-about.ts",
    required: true,
    code: [
      'export const ASK_ABOUT = "";',
      'export const ASK_ABOUT_FILE = "";',
      'export const ABOUT_SECTION_TITLE = "";',
      'export const ASK_HANDOFF_NAME = "";',
      "export const ASKS_WITHIN_MS = 0;",
      'export const ASK_NOT_OPENED = "";',
      'export const ASK_UNAVAILABLE = "";',
      'export const ASK_TIMED_OUT = "";',
      'export const askAboutHint = () => "";',
      "export const canAskAbout = () => false;",
      "export const isAskingAbout = () => false;",
      "export const useCanAskAbout = () => false;",
      "export const resetAskAboutForTest = () => {};",
      "export const askAbout = () => false;",
      "",
    ].join("\n"),
  },
  {
    file: "src/components/graph-journey/ask-target.ts",
    required: true,
    code: [
      'export const DUPLICATE_DOMAIN_REFUSAL = "";',
      'const NONE = { kind: "none" };',
      "export const sameAskTarget = () => false;",
      "export const hasDuplicateDomain = () => false;",
      "export const validateAskTarget = () => NONE;",
      "export const resolveAtlasNode = () => NONE;",
      "export const resolveSearchHit = () => NONE;",
      "export const resolvePlaceNode = () => NONE;",
      "export const resolveInspectorTarget = () => NONE;",
      "export const resolveOpenFileTarget = () => NONE;",
      "export const resolveNodeRef = () => NONE;",
      "export const resolveRiverFocusTarget = () => NONE;",
      "",
    ].join("\n"),
  },
  {
    file: "src/components/graph-journey/ask-handoff.tsx",
    required: true,
    code: [
      "export const ASK_ICON = null;",
      'export const leafKeyOf = () => "";',
      'export const askFileHint = () => "";',
      "export const captureAskPress = () => null;",
      "export const askForNode = () => null;",
      "export const clearFileApproval = () => {};",
      "export const pruneFileApproval = () => {};",
      "export const peekFileApproval = () => null;",
      "export const claimFileApproval = () => null;",
      "export const bindClaimedTransition = () => {};",
      "export const releaseFailedTransition = () => {};",
      "export const consumeOrClearApproval = () => false;",
      "export const beginPlaceTransition = () => ({ bind() {}, abort() {}, enter() {}, consume: () => false });",
      "export const onGoPlace = () => {};",
      "export const onPlaceLeft = () => {};",
      "export const watchReturn = () => () => {};",
      "export const restoreInspector = () => {};",
      "export const resetAskHandoffForTest = () => {};",
      "export const launchCapturedAsk = () => {};",
      "export const launchColdAsk = () => {};",
      "export const launchAsk = () => {};",
      "export const handleRiverAltA = () => false;",
      "export const runAskDispatch = () => {};",
      "export const clearAboutOpenFailure = () => {};",
      "export const settleAboutOpen = () => {};",
      "export const openSavedAboutNode = async () => false;",
      "export const prepareAboutLiveOpen = async () => false;",
      "",
    ].join("\n"),
  },
];

const PREFIX = "\0mobile-companion-trim:";

function normalized(id: string): string {
  return id.split("?")[0].replaceAll("\\", "/");
}

export function mobileStubOf(
  id: string,
  stubs: readonly MobileTrimStub[] = MOBILE_COMPANION_STUBS,
): MobileTrimStub | null {
  const file = normalized(id);
  return stubs.find((stub) => file.endsWith(`/${stub.file}`)) ?? null;
}

export interface MobileCompanionTrimOptions {
  /** `"build"` limits the plugin to `vite build`; unset runs wherever listed. */
  apply?: "build";
  /** Target platform override; defaults to `process.env.TAURI_ENV_PLATFORM`. */
  platform?: string;
  /** Stub table override; defaults to {@link MOBILE_COMPANION_STUBS}. */
  stubs?: readonly MobileTrimStub[];
}

export function mobileCompanionTrim(options: MobileCompanionTrimOptions = {}): Plugin {
  const stubs = options.stubs ?? MOBILE_COMPANION_STUBS;
  const resolved = new Set<string>();
  let building = false;
  const isActive = () => isMobileBuildPlatform(options.platform ?? process.env.TAURI_ENV_PLATFORM);

  return {
    name: "keeper-mobile-companion-trim",
    enforce: "pre",
    ...(options.apply === undefined ? {} : { apply: options.apply }),
    configResolved(config) {
      building = config.command === "build";
    },
    buildStart() {
      resolved.clear();
    },
    async resolveId(source, importer, resolveOptions) {
      if (!isActive() || importer === undefined || importer.startsWith(PREFIX)) {
        return null;
      }
      const target = await this.resolve(source, importer, { ...resolveOptions, skipSelf: true });
      if (target === null || target.external) {
        return null;
      }
      const stub = mobileStubOf(target.id, stubs);
      if (stub === null) {
        return null;
      }
      resolved.add(stub.file);
      return `${PREFIX}${stub.file}`;
    },
    load(id) {
      if (!isActive() || !id.startsWith(PREFIX)) {
        return null;
      }
      const file = id.slice(PREFIX.length);
      const stub = stubs.find((candidate) => candidate.file === file);
      if (stub === undefined) {
        this.error(`mobile companion trim: no stub for ${file}`);
      }
      return stub.code;
    },
    buildEnd(error) {
      if (error !== undefined || !building || !isActive()) {
        return;
      }
      const missing = stubs
        .filter((stub) => stub.required && !resolved.has(stub.file))
        .map((stub) => stub.file);
      if (missing.length > 0) {
        this.error(
          `mobile companion trim: never resolved ${missing.join(", ")}; check scripts/vite-mobile-companion-trim.ts`,
        );
      }
    },
  };
}
