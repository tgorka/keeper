/**
 * The River view's desktop binding (journey E02 S4): the same lazy view as `journey-view.tsx`, given
 * what only keeper's shell does — `journey_open_window` and the leaf viewer, whose module reads the
 * files cache through shell commands and loads only when a leaf opens. The Web UI binds
 * `JourneyView` without it (`src/web/views.tsx`), so the extension page holds no shell command.
 */
import { openUrl } from "@tauri-apps/plugin-opener";
import {
  Component,
  type ComponentType,
  type LazyExoticComponent,
  lazy,
  type ReactNode,
  Suspense,
  useEffect,
} from "react";
import type { ListedFile } from "@/components/graph-journey/drive-icons";
import type {
  JourneyConversationShell,
  JourneyShell,
  WindowFileDropEvent,
} from "@/components/graph-journey/shell-port";
import type { StandaloneFileWindowProps } from "@/components/graph-journey/standalone-file-window";
import * as riverParts from "@/components/keeperbook/river/river-parts";
import { dictationCapture, provideDictationCapture } from "@/components/voice/dictation-sound";
import { linuxChords } from "@/lib/chord";
import { closeThisWindow } from "@/lib/close-report";
import {
  type JourneyRecovery,
  JourneyView,
  type JourneyViewProps,
} from "@/lib/contributions/journey-view";
import { logFailure } from "@/lib/failure";
import { filesReadonlyListAll } from "@/lib/files-list-all";
import {
  connectionChange,
  connectionsSubscribe,
  connectionsUnsubscribe,
  filesDelete,
  filesDeletePlan,
  filesReadonlyGet,
  filesReadonlyRoots,
  filesReadonlyText,
  filesRename,
  filesUploadCancel,
  filesUploadPlan,
  filesUploadRun,
  graphNodeOfEntry,
  journeyOpenWindow,
  searchLeaveOut,
  searchLeftOut,
  sessionsPromoteTarget,
  sourceAskAgain,
  sourceOpen,
  uiOpenFilesInWindowGet,
} from "@/lib/ipc/client";
import type { CompanionReason } from "@/lib/ipc/gen/CompanionReason";
import { openKeeperLink } from "@/lib/links/open-link";
import { companionElsewhere } from "@/lib/places/companion-elsewhere";
import { keptHistory } from "@/lib/places/history";
import { keptPlaces } from "@/lib/places/kept";
import { createsStore, publishedPlaces, showPlaces } from "@/lib/places/published";
import { accountStore } from "@/lib/stores/account";
import { accountsStore } from "@/lib/stores/accounts";
import {
  type CompanionState,
  companionLocalEnvironment,
  companionStore,
} from "@/lib/stores/companion";
import {
  afterKeysReleased,
  discardPendingCompanionDraft,
  openCompanion,
} from "@/lib/stores/companion-inside";
import { pageOverMap, useKeeperbook } from "@/lib/stores/keeperbook";
import { openFilesPrefStore } from "@/lib/stores/open-files-pref";
import { leadToNewGoogleConnection } from "@/lib/stores/pending-connection";
import { ensurePinnedCompanion } from "@/lib/stores/pinned-companion";
import { platformStore } from "@/lib/stores/platform";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import { shellRegistryStore } from "@/lib/stores/shell-registry";

const LeafViewer = lazy(() =>
  import("@/components/graph-journey/leaf-viewer").then((module) => ({
    default: module.LeafViewer,
  })),
);

// keeper hears a dictation itself; the river in a browser is given no microphone.
provideDictationCapture(async (options) =>
  (await import("@/components/voice/dictation-capture")).startDictationCapture(options),
);

const MapCorner = lazy(() => import("./map-corner"));
const OpenFileWorkspace = lazy(() => import("@/components/workspace/open-file-workspace"));

const LazyStandaloneFileWindow = lazy(
  () => import("@/components/graph-journey/standalone-file-window"),
);

/** The text of a drive's file, brought to this device first. */
async function readFile(domain: string, entryId: string): Promise<string> {
  await filesReadonlyGet(domain, entryId);
  return (await filesReadonlyText(domain, entryId)).text;
}

/**
 * What each feature of keeper says on the map (epic-journey-places), read only while the map is on
 * screen and in a chunk of its own: neither keeper's first one nor the map's holds a feature.
 * A failed import starts a fresh generation so a transient load failure never latches forever.
 */
function feedsGeneration(
  load: () => Promise<{ default: ComponentType }>,
): () => LazyExoticComponent<ComponentType> {
  let current = make();
  function make(): LazyExoticComponent<ComponentType> {
    const next: LazyExoticComponent<ComponentType> = lazy(() =>
      load().catch((error: unknown) => {
        if (next === current) current = make();
        throw error;
      }),
    );
    return next;
  }
  return () => current;
}

const placeFeeds = feedsGeneration(() => import("@/lib/places/feeds"));
const phonePlaceFeeds = feedsGeneration(async () => ({
  default: (await import("@/lib/places/feeds")).PhonePlaceFeeds,
}));

/** Recovery actions beside Retry when the River map fails on mobile (no process-exit Quit). */
const baseJourneyRecovery: JourneyRecovery = {
  onSettings: () => {
    primaryViewStore.getState().setView("settings");
  },
  onLogs: () => {
    settingsUiStore.getState().revealSection("about", "debug-mode");
    primaryViewStore.getState().setView("settings");
  },
  onUpdate: () => {
    settingsUiStore.getState().revealSection("about");
    primaryViewStore.getState().setView("settings");
  },
};

/** Recovery actions beside Retry when the River map fails in the main desktop window (E01-REQ-11). */
const desktopJourneyRecovery: JourneyRecovery = {
  ...baseJourneyRecovery,
  onQuit: () => {
    void import("@tauri-apps/plugin-process")
      .then(({ exit }) => exit(0))
      .catch(logFailure("journey.quit"));
  },
};

/** What features say on the map is less than the map: when it does not come the map stands without it, and so does a view over it. */
class FeedsBoundary extends Component<{ children: ReactNode }, { failed: boolean }> {
  override state = { failed: false };

  static getDerivedStateFromError(): { failed: boolean } {
    return { failed: true };
  }

  override componentDidCatch(error: Error): void {
    logFailure("journey.feeds")(error);
  }

  override render(): ReactNode {
    return this.state.failed ? null : this.props.children;
  }
}

const logListing = logFailure("journey.driveIcons");

/** The system's own chooser, for a folder; `null` where none was chosen. */
async function pickFolder(): Promise<string | null> {
  const { open } = await import("@tauri-apps/plugin-dialog");
  const picked = await open({ directory: true, multiple: false, title: "Export into this folder" });
  return typeof picked === "string" ? picked : null;
}

/** The system's own chooser, for files or folders to upload by path; `null` when none chosen. */
async function pickSources(folders: boolean): Promise<string[] | null> {
  const { open } = await import("@tauri-apps/plugin-dialog");
  const picked = await open({ multiple: true, directory: folders });
  if (picked === null) return null;
  const list = Array.isArray(picked) ? picked : [picked];
  return list.length === 0 ? null : list;
}

/** Subscribe to OS file/folder drag-and-drop events on the current desktop webview. */
async function onFileDrop(listener: (event: WindowFileDropEvent) => void): Promise<() => void> {
  const { getCurrentWebview } = await import("@tauri-apps/api/webview");
  return getCurrentWebview().onDragDropEvent((event) => {
    const payload = event.payload;
    if (payload.type === "leave") {
      listener({ type: "leave" });
      return;
    }
    listener({
      type: payload.type,
      paths: "paths" in payload ? payload.paths : [],
      position: payload.position,
    });
  });
}

/**
 * The files in the folder `name` at the top of every drive, from the replicas on this device; a drive
 * that cannot be listed leaves the others theirs.
 */
async function filesOfTopFolder(name: string): Promise<ListedFile[]> {
  const roots = await filesReadonlyRoots();
  const listed = await Promise.allSettled(
    roots.map(async ({ domain, drive }) => {
      const top = await filesReadonlyListAll(domain, drive, "");
      const folder = top.entries.find(
        (entry) => entry.kind === "folder" && entry.name.toLowerCase() === name,
      );
      if (folder === undefined) return [];
      const { entries } = await filesReadonlyListAll(domain, drive, folder.path);
      return entries
        .filter((entry) => entry.kind !== "folder")
        .map(({ id, name, size }) => ({ domain, name, entryId: id, size }));
    }),
  );
  return listed.flatMap((one) => {
    if (one.status === "fulfilled") return one.value;
    logListing(one.reason);
    return [];
  });
}

/**
 * What a row and the main act of the Conversations place do (CO/AD-10, D-120): the companion here, in
 * keeper's own window, or in its separate one, as the person chose last. A detached window has only the
 * separate one (`window_gate.rs`). The place's feed takes it from here, so no feed holds a shell command
 * of its own.
 */
export const companionShell = { open: openCompanion };

/** Companion status reasons that make starting or talking to T3 unavailable (history issues do not). */
const UNUSABLE_COMPANION_REASONS = new Set<CompanionReason>([
  "unavailable",
  "off",
  "no_cli",
  "not_running",
  "not_yours",
  "wrong_version",
  "not_connected",
  "revoked",
]);

function isCompanionUsable({ on, status }: Pick<CompanionState, "on" | "status">): boolean {
  if (on === false || status === null) return false;
  if (!status.enabled || !status.connected || !status.available) return false;
  return status.reason === null || !UNUSABLE_COMPANION_REASONS.has(status.reason);
}

type SubjectModuleLoader = () => Promise<typeof import("@/components/companion-chat/subject")>;
const defaultSubjectLoader: SubjectModuleLoader = () =>
  import("@/components/companion-chat/subject");
let loadSubjectModule: SubjectModuleLoader = defaultSubjectLoader;

/** Test-only hook to delay or intercept the lazy subject formatter import (story 3.4 B1). */
export function setSubjectLoaderForTest(loader: SubjectModuleLoader | null): void {
  loadSubjectModule = loader ?? defaultSubjectLoader;
}

let desktopAuthorityGen = 0;
let lastCompanionAuthoritySig = "";
const desktopAuthorityListeners = new Set<() => void>();

function companionAuthoritySig(state: CompanionState): string {
  return JSON.stringify([
    state.on,
    state.status?.enabled ?? null,
    state.status?.connected ?? null,
    state.status?.available ?? null,
    state.status?.reason ?? null,
    state.told,
    companionLocalEnvironment() ?? "",
  ]);
}

function bumpDesktopAuthority(): void {
  desktopAuthorityGen += 1;
  for (const listener of desktopAuthorityListeners) listener();
}

lastCompanionAuthoritySig = companionAuthoritySig(companionStore.getState());
companionStore.subscribe((state) => {
  const sig = companionAuthoritySig(state);
  if (sig !== lastCompanionAuthoritySig) {
    lastCompanionAuthoritySig = sig;
    bumpDesktopAuthority();
  }
});
accountsStore.subscribe((now, before) => {
  if (now.accounts !== before.accounts) bumpDesktopAuthority();
});
accountStore.subscribe((now, before) => {
  if (now.vm !== before.vm) bumpDesktopAuthority();
});
shellRegistryStore.subscribe((now, before) => {
  if (now.registry !== before.registry) bumpDesktopAuthority();
});
if (typeof window !== "undefined") {
  window.addEventListener("keeper:drives-changed", bumpDesktopAuthority);
}

/** A node and the conversations: those saved in it, and a new one about it. */
const desktopConversation: JourneyConversationShell = {
  localEnvironment: companionLocalEnvironment,
  canChat: () => isCompanionUsable(companionStore.getState()),
  subscribeAvailability: (listener) => {
    desktopAuthorityListeners.add(listener);
    return () => {
      desktopAuthorityListeners.delete(listener);
    };
  },
  linuxShortcuts: () => linuxChords(),
  afterKeysReleased,
  discardPendingDraft: discardPendingCompanionDraft,
  ask: async (subject, options) => {
    const startGen = desktopAuthorityGen;
    const stillCurrent = () =>
      options?.isCurrent?.() !== false &&
      desktopAuthorityGen === startGen &&
      isCompanionUsable(companionStore.getState());
    if (!stillCurrent()) return false;
    const { formatAboutSubject } = await loadSubjectModule();
    if (!stillCurrent()) return false;
    const prompt = formatAboutSubject(subject);
    if (prompt === null) return false;
    return await openCompanion(
      { prompt },
      {
        enters: false,
        oneShotDraft: true,
        actionId: options?.actionId,
        isCurrent: stillCurrent,
      },
    );
  },
  openInT3: ({ threadId, environmentId }) => openCompanion({ threadId, environmentId }),
  openAboutRow: ({ environmentId, threadId }) =>
    openCompanion({ threadId, environmentId }, { enters: false, aboutRow: true }),
  aboutSection: async () =>
    (await import("@/components/agents-inside/node-conversations")).NodeConversations,
  elsewhere: companionElsewhere,
  chat: async () => (await import("@/components/companion-chat/companion-chat")).CompanionChat,
};

/** keeper's shell, as the River view asks for it. */
export const desktopJourneyShell: JourneyShell = {
  openWindow: journeyOpenWindow,
  // Standalone OS file windows exist on desktop builds only (`disclosure === null`; iOS and
  // Android reduced builds carry a device disclosure and keep the in-app `LeafViewer` dialog;
  // 0.14.2 review H1).
  canOpenFileWindow: () => platformStore.getState().disclosure === null,
  files: {
    rename: filesRename,
    deletePlan: filesDeletePlan,
    delete: filesDelete,
    uploadPlan: filesUploadPlan,
    uploadRun: filesUploadRun,
    uploadCancel: filesUploadCancel,
    pickSources,
    onFileDrop,
  },
  connections: {
    subscribe: connectionsSubscribe,
    unsubscribe: connectionsUnsubscribe,
    change: connectionChange,
    leadToNewGoogleConnection,
  },
  leftOut: { read: searchLeftOut, change: searchLeaveOut },
  pickFolder,
  pictures: { read: readFile, list: filesOfTopFolder },
  openLink: openKeeperLink,
  openAddress: openUrl,
  sources: { open: sourceOpen, askAgain: sourceAskAgain },
  places: { ...keptPlaces, history: keptHistory, feeds: publishedPlaces, showing: showPlaces },
  nodeOfEntry: async (domain, entryId) =>
    (await graphNodeOfEntry(domain, entryId)).node?.id ?? null,
  keeperbook: riverParts,
  playsMedia: true,
  LeafViewer,
  FileWorkspace: OpenFileWorkspace,
  nodeOpen: async (module) => (await import("@/lib/contributions/node-open")).openerFor(module),
  commands: {
    openCompanion: (target) => openCompanion(target),
    pinnedCompanion: ensurePinnedCompanion,
    moduleDrives: (module) => {
      const create = createsStore.getState()[module];
      return create?.drives ?? null;
    },
    prepareCreate: (module, drive) => {
      const create = createsStore.getState()[module];
      if (create == null) return `No creation form is available for ${module}.`;
      if (create.open) return create.open(drive);
      if (create.act.off !== null && create.act.off !== undefined) return create.act.off;
      const result = create.act.run();
      return typeof result === "string" ? result : null;
    },
  },
  talk: {
    panel: async () => (await import("@/components/workspace/river-talk")).RiverTalk,
    dictates: () =>
      platformStore.getState().desktop?.chord === "linux" && dictationCapture() !== null,
  },
  promote: {
    target: sessionsPromoteTarget,
    panel: async () => (await import("@/components/sessions/promote-panel")).PromotePanel,
  },
  conversation: desktopConversation,
};

/**
 * A phone's and a tablet's (D-116): the map is read there. The graph module binds no change, and neither the
 * connections, the companion nor a computer's folders are on such a device. Pins and history are its own.
 */
export const phoneJourneyShell: JourneyShell = {
  ...desktopJourneyShell,
  changes: false,
  queries: false,
  touch: true,
  Corner: (props) => (
    <Suspense fallback={null}>
      <MapCorner {...props} />
    </Suspense>
  ),
  // There is one window, and a file opens over the map with no conversation beside it.
  openWindow: undefined,
  FileWorkspace: undefined,
  files: undefined,
  connections: undefined,
  leftOut: undefined,
  pickFolder: undefined,
  sources: undefined,
  commands: undefined,
  talk: undefined,
  promote: undefined,
  conversation: undefined,
};

const TabletLeafViewer = lazy(() => import("./tablet-leaf-viewer"));

/** A tablet's: one press on a page of Keeperbook leads to Keeperbook's own view over the map, to be written in. */
export const tabletJourneyShell: JourneyShell = {
  ...phoneJourneyShell,
  LeafViewer: TabletLeafViewer,
  useCovered: () => useKeeperbook(pageOverMap),
};

/** Whether this is a phone's or a tablet's build: Rust says so before the bundle runs. */
const onPhone = () => platformStore.getState().disclosure !== null;

/**
 * A node's detached window's: `window_gate.rs` keeps the organise commands, what the search leaves out,
 * the export and the replica's listing to the app window, which alone has a Files view to show a file in. No
 * feature stands in a detached one, so nothing of a module's is opened there either (D-77).
 */
export const detachedJourneyShell: JourneyShell = {
  ...desktopJourneyShell,
  files: undefined,
  connections: undefined,
  leftOut: undefined,
  pickFolder: undefined,
  openLink: undefined,
  nodeOfEntry: undefined,
  // No shelf stands in a node's window, and nothing in it leads to Keeperbook's own view.
  keeperbook: undefined,
  playsMedia: undefined,
  closeWindow: closeThisWindow,
  pictures: { read: readFile },
  nodeOpen: undefined,
  promote: undefined,
  talk: undefined,
  // A conversation is begun beside the map it is about: in the app window.
  conversation: {
    ...desktopConversation,
    ask: undefined,
    subscribeAvailability: undefined,
    linuxShortcuts: undefined,
    afterKeysReleased: undefined,
    discardPendingDraft: undefined,
    aboutSection: undefined,
    openAboutRow: undefined,
  },
  commands: {
    openCompanion: (target) => openCompanion(target),
    pinnedCompanion: ensurePinnedCompanion,
  },
};

/**
 * The River view in keeper's own windows: the app window and a node's detached window. A detached
 * one shows the same flags for what is on the map, and none of a feature's: their feeds read what the
 * window gate keeps to the app window (JP/AD-3).
 */
export function DesktopJourneyView(props: Omit<JourneyViewProps, "shell">) {
  useEffect(() => {
    let live = true;
    void uiOpenFilesInWindowGet()
      .then((value) => {
        if (live) openFilesPrefStore.getState().setOpenInWindow(value);
      })
      .catch(logFailure("journey.openFilesPref"));
    return () => {
      live = false;
    };
  }, []);
  const phone = onPhone();
  const shell = props.detached
    ? detachedJourneyShell
    : phone
      ? platformStore.getState().tablet
        ? tabletJourneyShell
        : phoneJourneyShell
      : desktopJourneyShell;
  const Feeds = phone ? phonePlaceFeeds() : placeFeeds();
  const defaultRecovery = phone ? baseJourneyRecovery : desktopJourneyRecovery;
  return (
    <>
      <JourneyView
        {...props}
        shell={shell}
        recovery={props.detached ? undefined : (props.recovery ?? defaultRecovery)}
      />
      {!props.detached && (
        <FeedsBoundary>
          <Suspense fallback={null}>
            <Feeds />
          </Suspense>
        </FeedsBoundary>
      )}
    </>
  );
}

/** A standalone OS file viewer window (`journey.html?link=…&mode=file`, 0.14.2 E04-REQ-01). */
export function DesktopJourneyFileWindow({
  crumb,
  ...props
}: StandaloneFileWindowProps & { crumb: ReactNode }) {
  return (
    <Suspense fallback={crumb}>
      <LazyStandaloneFileWindow {...props} />
    </Suspense>
  );
}
