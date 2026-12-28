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
  useMemo,
} from "react";
import { toast } from "sonner";
import { useStore } from "zustand";
import type { ListedFile } from "@/components/graph-journey/drive-icons";
import type { JourneyShell, WindowFileDropEvent } from "@/components/graph-journey/shell-port";
import type { StandaloneFileWindowProps } from "@/components/graph-journey/standalone-file-window";
import * as riverParts from "@/components/keeperbook/river/river-parts";
import { MenuMeanwhile } from "@/components/layout/menu-meanwhile";
import { dictationCapture, provideDictationCapture } from "@/components/voice/dictation-sound";
import { closeThisWindow } from "@/lib/close-report";
import {
  companionShell,
  desktopConversation,
  detachedConversation,
  setSubjectLoaderForTest,
} from "@/lib/contributions/journey-companion-desktop";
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
  filesNodeOfEntry,
  filesReadonlyGet,
  filesReadonlyRoots,
  filesReadonlyText,
  filesRename,
  filesUploadCancel,
  filesUploadPlan,
  filesUploadRun,
  journeyOpenWindow,
  searchLeaveOut,
  searchLeftOut,
  sessionsPromoteTarget,
  sourceAskAgain,
  sourceOpen,
  uiOpenFilesInWindowGet,
} from "@/lib/ipc/client";
import { openKeeperLink } from "@/lib/links/open-link";
import { entryOfOpenNote, noteAt, onNoteFile } from "@/lib/open-note";
import { openSetting } from "@/lib/open-setting";
import { pickedFiles } from "@/lib/picked-files";
import { keptHistory } from "@/lib/places/history";
import { keptPlaces } from "@/lib/places/kept";
import { createsStore, drawnStore, publishedPlaces, showPlaces } from "@/lib/places/published";
import { coverRiver } from "@/lib/places/under-list";
import { sideMenuKeys, toggleSideMenu } from "@/lib/side-menu";
import { commandPaletteStore } from "@/lib/stores/command-palette";
import { openCompanion } from "@/lib/stores/companion-inside";
import { pageOverMap, useKeeperbook } from "@/lib/stores/keeperbook";
import { openFilesPrefStore } from "@/lib/stores/open-files-pref";
import { leadToNewGoogleConnection } from "@/lib/stores/pending-connection";
import { ensurePinnedCompanion } from "@/lib/stores/pinned-companion";
import { platformStore } from "@/lib/stores/platform";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { roomsStore } from "@/lib/stores/rooms";
import { sideMenuStore } from "@/lib/stores/side-menu";
import { awaitField } from "@/lib/typed-ahead";

export { companionShell, setSubjectLoaderForTest };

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
    openSetting("about", "debug-mode");
  },
  onUpdate: () => {
    openSetting("about");
  },
};

/** The line beside Options (E04-REQ-02). It comes once the map has drawn, and one that does not come takes nothing down. */
const LateLine = lazy(async (): Promise<{ default: ComponentType }> => {
  try {
    return await import("./needs-line");
  } catch (raw) {
    logFailure("journey.needsLine")(raw);
    return { default: () => null };
  }
});
const loadPlacesList = async () =>
  (await import("@/components/graph-journey/places/places-list")).PlacesList;
/** The list is drawn by then, and has taken what was typed for it: else it was not wanted any more. */
const DRAWN_MS = 300;
/** By a press: what is typed until the list is there chooses a row of it, and is no key of the map's. */
const placesList = () => {
  const over = awaitField();
  const list = loadPlacesList();
  // One that does not come leaves nothing for the field that had the cursor before.
  list.then(() => void setTimeout(over, DRAWN_MS), over);
  return list;
};

/** Not every webview tells when it is idle: then this long after the map has drawn. */
const IDLE_MS = 1_500;
/** Runs `then` once the window has nothing better to do; the answer calls it off. */
function whenIdle(then: () => void): () => void {
  if (typeof requestIdleCallback === "function") {
    const asked = requestIdleCallback(then, { timeout: IDLE_MS * 4 });
    return () => cancelIdleCallback(asked);
  }
  const timer = setTimeout(then, IDLE_MS);
  return () => clearTimeout(timer);
}

function Line() {
  const drawn = useStore(drawnStore, (s) => s.drawn);
  // The list of places comes ahead of its press, for that one is waited for; what fails here is said by the press.
  useEffect(() => {
    if (drawn)
      return whenIdle(() => void loadPlacesList().catch(logFailure("journey.placesAhead")));
  }, [drawn]);
  return drawn ? (
    <Suspense fallback={null}>
      <LateLine />
    </Suspense>
  ) : null;
}

/** Loads what a menu waits for before it is asked for: once the map has drawn, and the window has nothing to do. The press asks again for what did not come. */
function AheadOfPress({ load }: { load(): Promise<unknown> }) {
  const drawn = useStore(drawnStore, (s) => s.drawn);
  useEffect(() => {
    if (drawn) return whenIdle(() => void load().catch(logFailure("journey.aheadOfPress")));
  }, [drawn, load]);
  return null;
}

/** Recovery actions beside Retry when the River map fails in the main desktop window (E01-REQ-11). */
const desktopJourneyRecovery: JourneyRecovery = {
  ...baseJourneyRecovery,
  placesList,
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
  return await pickedFiles(await open({ multiple: true, directory: folders }));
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
  placesList,
  coverRiver,
  Line,
  sideMenu: {
    shown: () => sideMenuStore.getState().shown,
    toggle: toggleSideMenu,
    chord: sideMenuKeys,
  },
  say: (sentence) => void toast(sentence, { id: "journey-says" }),
  nodeOfEntry: async (domain, entryId) => {
    const node = await filesNodeOfEntry(domain, entryId);
    // An archived node is not on the map.
    return node?.lifecycle === "active" ? node.id : null;
  },
  keeperbook: riverParts,
  playsMedia: true,
  notes: {
    editor: async () => (await import("./note-in-frame")).default,
    entryOf: entryOfOpenNote,
    onFile: onNoteFile,
    noteAt,
  },
  LeafViewer,
  FileWorkspace: OpenFileWorkspace,
  nodeOpen: async (module) => (await import("@/lib/contributions/node-open")).openerFor(module),
  commands: {
    openCompanion: (target) => openCompanion(target),
    own: async () => (await import("@/components/graph-journey/commands/keepers-own")).OwnInBar,
    runCommand: (id) =>
      void import("@/components/command-palette/actions")
        .then(({ dispatchPaletteAction }) =>
          dispatchPaletteAction(id, roomsStore.getState().selected),
        )
        .catch(logFailure("journey.runCommand")),
    openPalette: () => commandPaletteStore.getState().open(),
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
  folderTexts: async () =>
    (await import("@/components/settings/folder-texts-stone")).FolderTextsStone,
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
  placesList: undefined,
  Line: undefined,
  sideMenu: undefined,
  // There is one window, and a file opens over the map with no conversation beside it.
  openWindow: undefined,
  FileWorkspace: undefined,
  files: undefined,
  connections: undefined,
  leftOut: undefined,
  pickFolder: undefined,
  sources: undefined,
  notes: undefined,
  commands: undefined,
  talk: undefined,
  promote: undefined,
  conversation: undefined,
  folderTexts: undefined,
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
  placesList: undefined,
  Line: undefined,
  sideMenu: undefined,
  // No shelf stands in a node's window, and nothing in it leads to Keeperbook's own view.
  keeperbook: undefined,
  notes: undefined,
  playsMedia: undefined,
  closeWindow: closeThisWindow,
  pictures: { read: readFile },
  nodeOpen: undefined,
  promote: undefined,
  talk: undefined,
  // A conversation is begun beside the map it is about: in the app window.
  conversation: detachedConversation,
  folderTexts: undefined,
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
export function DesktopJourneyView({
  accounts,
  ...props
}: Omit<JourneyViewProps, "shell"> & {
  /** The person's accounts for Options, from the window whose dialogs ask about them: no other loads them. */
  accounts?: JourneyShell["accounts"];
}) {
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
  const appShell = useMemo(() => ({ ...desktopJourneyShell, accounts }), [accounts]);
  const shell = props.detached
    ? detachedJourneyShell
    : phone
      ? platformStore.getState().tablet
        ? tabletJourneyShell
        : phoneJourneyShell
      : appShell;
  const Feeds = phone ? phonePlaceFeeds() : placeFeeds();
  const defaultRecovery = phone ? baseJourneyRecovery : desktopJourneyRecovery;
  return (
    <>
      <JourneyView
        {...props}
        shell={shell}
        recovery={props.detached ? undefined : (props.recovery ?? defaultRecovery)}
        meanwhile={props.detached ? undefined : <MenuMeanwhile />}
      />
      {shell.accounts && <AheadOfPress load={shell.accounts} />}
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
