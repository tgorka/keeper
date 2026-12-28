/**
 * What the River view asks of keeper's shell (journey E02 S4, RJ/AD-14): a node's own window and the
 * leaf viewer over the device's files cache. The desktop binding supplies it
 * (`src/lib/contributions/journey-shell.tsx`); the Web UI's binding does not, so the journey chunk
 * imports no shell command and the extension page bundles none (`check:web-extension`).
 */
import type { ComponentType, FunctionComponent } from "react";
import type { OpenFileWorkspaceProps } from "@/components/workspace/open-file-workspace";
import type { RiverTalkProps } from "@/components/workspace/river-talk";
import type { LeftOutPort } from "@/hooks/use-left-out";
import type { Collide } from "@/lib/ipc/gen/Collide";
import type { ConnectionChange } from "@/lib/ipc/gen/ConnectionChange";
import type { ConnectionRefusedVm } from "@/lib/ipc/gen/ConnectionRefusedVm";
import type { ConnectionsVm } from "@/lib/ipc/gen/ConnectionsVm";
import type { DeletePlanVm } from "@/lib/ipc/gen/DeletePlanVm";
import type { UploadPlanVm } from "@/lib/ipc/gen/UploadPlanVm";
import type { UploadProgressVm } from "@/lib/ipc/gen/UploadProgressVm";
import type { UploadRunVm } from "@/lib/ipc/gen/UploadRunVm";
import type { NoteId } from "@/lib/notes/gone";
import type { AboutSectionProps, AskAttemptOptions } from "@/lib/places/about-section";
import type { SourcesPort } from "@/lib/sources/port";
import type { PendingConnectionDraft } from "@/lib/stores/pending-connection";
import type { FileFrame } from "@/lib/viewers/file-frame";
import type { OwnInBarProps } from "./commands/keepers-own";
import type { OpenCompanion, ReadPinnedCompanion } from "./commands/nixi";
import type { MenuPartProps } from "./context-menu";

export type {
  AboutActivationToken,
  AboutNodeTarget,
  AboutOpenContext,
  AboutSectionProps,
  AskAttemptOptions,
} from "@/lib/places/about-section";
export type { ReadPinnedCompanion };

import type { DrivePictures } from "./drive-icons";
import type { LeafViewerProps } from "./leaf-viewer";
import type { Opened, PlacesPort } from "./places/contract";
import type { PlacesListProps } from "./places/places-list";

/** OS file/folder drag-and-drop event over the desktop window (physical pixel position). */
export type WindowFileDropEvent =
  | { type: "enter" | "over" | "drop"; paths: string[]; position: { x: number; y: number } }
  | { type: "leave" };

/**
 * keeper's own window's bridges for drive file/folder organisation (`keeper_files::organise`). A
 * detached journey window has none (`window_gate.rs`): it goes through the Core API, which deletes
 * no folder that is not empty.
 */
export interface JourneyFilesShell {
  rename(domain: string, drive: string, path: string, name: string): Promise<string>;
  deletePlan(domain: string, drive: string, path: string): Promise<DeletePlanVm>;
  delete(domain: string, drive: string, path: string): Promise<void>;
  /** Plan a path-based upload of local files/folders into `folder` of `drive` (zero bytes in JS). */
  uploadPlan?(
    domain: string,
    drive: string,
    folder: string,
    sources: string[],
  ): Promise<UploadPlanVm>;
  /** Run a planned path-based upload with progress and cancel. */
  uploadRun?(
    domain: string,
    drive: string,
    folder: string,
    sources: string[],
    collide: Collide,
    runId: string,
    onProgress: (progress: UploadProgressVm) => void,
  ): Promise<UploadRunVm>;
  /** Cancel an in-flight path-based upload before its next file. */
  uploadCancel?(runId: string): Promise<void>;
  /** Native OS picker for files or folders; returns absolute paths (or `null` if cancelled). */
  pickSources?(folders: boolean): Promise<string[] | null>;
  /** Subscribe to OS file/folder drag-and-drop events on the current window (desktop). */
  onFileDrop?(listener: (event: WindowFileDropEvent) => void): Promise<() => void>;
}

/**
 * Connections bridge for following a Google address from the inbox (Story 4.2, C4-REQ-07/08).
 * Supplied by `journey-shell.tsx` on desktop; absent on the Web UI and detached windows so the web
 * extension bundles no shell commands (`check:web-extension`).
 */
export interface JourneyConnectionsShell {
  subscribe(onConnections: (connections: ConnectionsVm) => void): Promise<string>;
  unsubscribe(subscriptionId: string): Promise<void>;
  change(domain: string, change: ConnectionChange): Promise<ConnectionRefusedVm | null>;
  leadToNewGoogleConnection(draft: PendingConnectionDraft): boolean;
}

/** A note in the file frame, which the note editor keeps by itself. */
export interface NoteInFrameProps extends NoteId {
  /** What keeper has to tell whoever had it made. */
  notices?: readonly string[];
  frame: FileFrame;
  /** What it is called now, once whoever writes its first line has paused: the path and Back say it too. */
  onTitle(title: string): void;
  /** The note is there no more: nobody wrote in it, or it was deleted. */
  onGone(): void;
}

/** Bridge to keeper's notes (all-in-river E03-REQ-08): only the app window has them. */
export interface JourneyNotesShell {
  editor(): Promise<ComponentType<NoteInFrameProps>>;
  /** The id of a note's entry in its drive, once that has it. `path` is where it lay when it was opened. */
  entryOf(note: NoteId & { path?: string }): Promise<string | null>;
  /** Tells where the open note's file lies in its vault, and its link, each time that is elsewhere. Answers what ends it. */
  onFile(note: NoteId, heard: (at: { path: string; link: string }) => void): () => void;
  /** The note whose file lies at `path` of a domain's drive; `null` where that is none. */
  noteAt(domain: string, path: string): Promise<NoteId | null>;
}

/** What draws a thing its module opens (`node/open/v1`, D-77), over the map. */
export interface NodeOpenProps {
  opened: Opened;
  onClose(): void;
}

/** Where the promotion panel opens for a session folder or a saved conversation inside one (story 2.6). */
export interface PromoteTarget {
  rootId: string | null;
  sessionId: string | null;
  title: string;
  sessionPath: string;
  unavailable: string | null;
}

export interface PromotePanelProps {
  rootId: string;
  sessionId: string;
}

/** Desktop main-window bridge for the session promotion panel (story 2.6). */
export interface JourneyPromoteShell {
  target(
    domain: string,
    drive: string,
    path: string,
    allowInside?: boolean,
  ): Promise<PromoteTarget | null>;
  panel(): Promise<ComponentType<PromotePanelProps>>;
}

export interface ConversationChatProps {
  threadId: string;
  title?: string;
  onOpenInCompanion?: (threadId: string) => void | Promise<void>;
  className?: string;
}

export interface FolderTextsStoneProps {
  at: { server: string; domain: string; folder: string; title: string };
  /** The map holds several drives: the panel says whose texts these are. */
  several: boolean;
  onClose(): void;
  onChanged(): void;
}

/** Bridge from a saved conversation's node back to its conversation (story 2.6, C2-REQ-17; story 3.4). */
export interface JourneyConversationShell {
  /** This device's connected T3 environment id; `null` while disconnected or unknown. */
  localEnvironment(): string | null;
  /** Whether keeper's own chat view can talk to local T3 right now. */
  canChat(): boolean;
  /** Subscribe to changes in desktop companion Ask availability (returns unsubscribe). */
  subscribeAvailability?(listener: () => void): () => void;
  /** Whether Linux `Alt+A` shortcuts are active in this desktop main window. */
  linuxShortcuts?(): boolean;
  /**
   * Queue `run` until held keys are released via `keyup` (or run immediately when none are held).
   * Returns a cancel function; window blur cancels queued waiters rather than firing them.
   */
  afterKeysReleased?(run: () => void): () => void;
  /** Fence off and discard a specific (or active) pending one-shot Ask draft without touching unrelated drafts. */
  discardPendingDraft?(actionId?: number): void;
  /**
   * Begin a new conversation with one line in its draft that names `subject`, by title and link and nothing
   * more; the person writes on and sends it. Absent where there is no new one to begin.
   */
  ask?(subject: TalkSubject, options?: AskAttemptOptions): Promise<boolean>;
  /** Open a local or linked conversation in T3's window (`companion_open`). */
  openInT3(target: { threadId: string; environmentId?: string }): Promise<boolean>;
  /** Open a verified "Conversations about this" live row without moving keyboard focus into T3. */
  openAboutRow?(
    target: { environmentId: string; threadId: string },
    options?: AskAttemptOptions,
  ): Promise<boolean>;
  /** Lazily load the desktop "Conversations about this" Inspector section (story 3.4). */
  aboutSection?(): Promise<ComponentType<AboutSectionProps>>;
  elsewhere?: typeof import("@/lib/places/companion-elsewhere").companionElsewhere;
  /** Lazily load keeper's own chat view (`CompanionChat`), when reachable here. */
  chat?(): Promise<ComponentType<ConversationChatProps>>;
}

/**
 * What the river bar's commands need from the shell (epic-commands, CV/AD-6):
 * opening Nixi as a draft (never sent by itself; INV-2) and preparing a module's
 * creation form (`node/create/v1`) with node-decided drives.
 */
export interface JourneyCommandsShell {
  openCompanion?: OpenCompanion;
  /** What the bar finds of keeper itself: its places by name, and behind `>` the palette's commands (all-in-river E04-REQ-06). */
  own?(): Promise<FunctionComponent<OwnInBarProps>>;
  /** Runs one of those commands, by its id. */
  runCommand?(id: string): void;
  /** Opens the palette, where those commands stand by themselves. */
  openPalette?(): void;
  /** Read the device's pinned companion conversation, if any (Story 2.3). */
  pinnedCompanion?: ReadPinnedCompanion;
  /** Drives the module's nodes offer for `module::action::<drive>` completion; `null` while loading. */
  moduleDrives?(module: string): readonly string[] | null;
  /** Open the module's prepared create form with optional `drive`; returns refusal text or `null`. */
  prepareCreate?(module: string, drive?: string | null): string | null;
}

/** What a message is about: the stone or file before the person. */
export interface TalkSubject {
  title: string;
  link: string;
}

/** The person's conversation with their own agent, beside the stone (the app window alone). */
export interface TalkPort {
  /** The panel, in a chunk of its own: the press that opens it asks for it. */
  panel(): Promise<ComponentType<RiverTalkProps>>;
  /** Whether keeper hears a dictation itself here (Linux, through T3 Code on this device). */
  dictates(): boolean;
}

/** What the shell draws over the map's corner, under the breadcrumb. */
export interface MapCornerProps {
  /** The domains of the drives on the map. */
  drives: readonly string[];
  /** The folder the person stands on, in each drive that has it; none for all drives together. */
  at: readonly { server: string; domain: string; node: string }[];
  /** Say on the map why something did not go through. */
  onRefuse(sentence: string): void;
}

export interface JourneyShell {
  /**
   * Whether something of the shell's lies over the whole map now, which stands still under it: nothing moves and nothing is
   * asked by itself. A hook, and the same one for as long as the map stands.
   */
  useCovered?(): boolean;
  /** Given where the map has the whole screen and no bar beside it: a tablet held sideways. */
  Corner?: ComponentType<MapCornerProps>;
  /**
   * Whether anything may be changed from the map; `true` where nothing is said. `false` on a phone and a
   * tablet, whose graph module binds its reads alone (D-116). Asked through `lib/viewers/may-change.ts`.
   */
  changes?: boolean;
  /**
   * Whether the map answers Cypher; `true` where nothing is said. `false` on a phone and a tablet: a
   * query over a large drive takes more memory than they have (D-116).
   */
  queries?: boolean;
  /** The map is used with a finger alone: a phone, a tablet. Its rows are 44 px high at least. */
  touch?: boolean;
  /**
   * Open (or focus) the node a `keeper://view/journey?focus=…` link focuses in its own window:
   * the river map (`"river"`, default) or a standalone file viewer window (`"file"`, 0.14.2). Absent on a
   * phone and a tablet, which have one window.
   */
  openWindow?(link: string, title: string, mode?: "river" | "file"): Promise<unknown>;
  /**
   * Whether this host supports standalone OS file viewer windows (`true` on desktop, `false` on
   * phones where leaves open in the in-app `LeafViewer` dialog instead; 0.14.2 review H1).
   * Defaults to `true` when omitted so test shells exercise desktop standalone windows.
   */
  canOpenFileWindow?(): boolean;
  /** Desktop drive-organise bridges (subtree delete, Rust delete plans, validated rename). */
  files?: JourneyFilesShell;
  /** Desktop connections bridge for following a Google address from the inbox (Story 4.2). */
  connections?: JourneyConnectionsShell;
  /**
   * What a drive leaves out of the search (D-60), for a stone's menu. Absent in a node's own window and
   * on the web: the menu then says nothing of it.
   */
  leftOut?: LeftOutPort;
  /**
   * Ask for a folder of this computer, for a bundle to be written into (D-96); `null` where none was
   * chosen. Absent in a node's own window and on the web, which have no export: the menu says nothing of it.
   */
  pickFolder?(): Promise<string | null>;
  /** The drives' own pictures (`drive-icons.ts`), from the device's files. */
  pictures?: DrivePictures;
  /**
   * The person's pins, saved searches and seen notices, and what each feature of keeper says now
   * (epic-journey-places). Absent on the web: no flag stands there, Back and Forward still do.
   */
  places?: PlacesPort;
  /**
   * The list of everything keeper has on this device (all-in-river E04-REQ-01), loaded by the press on `Places`. Absent on the
   * web, in a node's own window and on a phone and a tablet: no such button stands there, and Options lists the map's places.
   */
  placesList?(): Promise<ComponentType<PlacesListProps>>;
  /**
   * The person's accounts and their acts, a group of Options, which waits for it (E04-REQ-03). The app window alone brings it
   * (`ground.tsx`), for its dialogs ask: the web and a node's own window load nothing of it, and a phone's and a tablet's drawer has them.
   */
  accounts?(): Promise<ComponentType<MenuPartProps>>;
  /** keeper's side menu, which Options shows and hides (E04-REQ-04). Absent where there is none, as `placesList` is. */
  sideMenu?: { shown(): boolean; toggle(): void; chord(): string };
  /** Puts what stands in the river out of reach, from the press that asks for that list until the answer is called. Given wherever the
   * list is, and not imported: what the map loads first keeps its size. */
  coverRiver?(view: Element | null): () => void;
  /** The one thing that needs the person, right before Options, once the map has drawn (E04-REQ-02). Absent where `placesList` is. */
  Line?: ComponentType;
  /**
   * Show the drive's file a `keeper://` link names where keeper shows files, for one that is no node
   * of the map (epic-journey-search, E05-REQ-07): a window opens nodes alone. Answers whether it did.
   * Absent where there is no such place.
   */
  openLink?(link: string): Promise<boolean>;
  /**
   * Hand a web address to the person's browser (D-83), from a node that stands for a web page. Absent on
   * the web, where a tab of the browser is opened.
   */
  openAddress?(address: string): Promise<unknown>;
  /**
   * keeper's own way out for what stands outside keeper and is no web page (D-89): the person is asked
   * first. Absent on the web, where the address is only shown.
   */
  sources?: SourcesPort;
  /** The node of a drive's entry on this device's map, or `null` while it has none (`FileFrame.openFile`). */
  nodeOfEntry?(domain: string, entryId: string): Promise<string | null>;
  /** What Keeperbook draws on the map, each part loaded when it is wanted (`page-parts.ts`). */
  keeperbook?: typeof import("@/components/keeperbook/river/river-parts");
  /** Close the window this map stands in; only a node's own window can. */
  closeWindow?(): Promise<void>;
  /**
   * A `keeper-media` block in a text is drawn with its player. The app window alone: `window_gate.rs`
   * keeps what the player asks for from a node's own window. Absent on the web.
   */
  playsMedia?: boolean;
  /** The note editor in the file frame; absent on the web, a phone, a tablet and in a node's own window. */
  notes?: JourneyNotesShell;
  /** The leaf viewer component (used by standalone file windows, mobile fallback and tests). */
  LeafViewer: ComponentType<LeafViewerProps>;
  /**
   * Optional docked file + conversation workspace host (story 1.5, CV/AD-8). Desktop shells supply
   * `OpenFileWorkspace` lazily here so the web extension bundle never pulls in Tauri companion IPC.
   */
  FileWorkspace?: ComponentType<OpenFileWorkspaceProps>;
  /**
   * What opens the things of `module`, whole with that module's own code: asked for by the press that
   * opens one (`pressed.ts`), so the map's chunk holds none of it. Absent in a node's own window and
   * on the web, where no feature stands. A node that no module opens is the `LeafViewer`'s.
   */
  nodeOpen?(module: string): Promise<ComponentType<NodeOpenProps>>;
  /** Says a sentence where the person is, also when a view covers the map. Without it the map says it itself. */
  say?(sentence: string): void;
  /** Bar command handlers (desktop / detached shell); absent on the Web UI, a phone and a tablet. */
  commands?: JourneyCommandsShell;
  /** The conversation on the map; absent on the web and in a node's own window. */
  talk?: TalkPort;
  /** Promotion panel door on session folders and saved conversations inside them (main window only). */
  promote?: JourneyPromoteShell;
  /** Conversation opener from a saved conversation's node (desktop / detached shell). */
  conversation?: JourneyConversationShell;
  /**
   * Lazy inline proposed-texts review panel for a folder stone (all-in-river E02-REQ-06).
   * Desktop main window only; absent on phones, detached windows, and the Web UI so the web
   * extension bundles no Tauri IPC (`check:web-extension`).
   */
  folderTexts?: () => Promise<ComponentType<FolderTextsStoneProps>>;
}
