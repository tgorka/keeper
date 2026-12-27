/**
 * What the River view asks of keeper's shell (journey E02 S4, RJ/AD-14): a node's own window and the
 * leaf viewer over the device's files cache. The desktop binding supplies it
 * (`src/lib/contributions/journey-shell.tsx`); the Web UI's binding does not, so the journey chunk
 * imports no shell command and the extension page bundles none (`check:web-extension`).
 */
import type { ComponentType } from "react";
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
import type { SourcesPort } from "@/lib/sources/port";
import type { PendingConnectionDraft } from "@/lib/stores/pending-connection";
import type { OpenCompanion, ReadPinnedCompanion } from "./commands/nixi";

export type { ReadPinnedCompanion };

import type { DrivePictures } from "./drive-icons";
import type { LeafViewerProps } from "./leaf-viewer";
import type { Opened, PlacesPort } from "./places/contract";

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

/** Canonical node identity scoped by server, domain, and local graph node ID (story 3.4). */
export interface AboutNodeTarget {
  server: string;
  domain: string;
  nodeId: string;
}

/** Opaque press-time River/Inspector snapshot captured at row activation (story 3.4). */
export interface AboutActivationToken {
  readonly actionId: number;
  readonly visitTicket: number;
  readonly authorityGen: number;
}

/** Action context carried across async handoff, revalidation and leave checks (story 3.4). */
export interface AboutOpenContext {
  /** Monotonic action id scoped to this single row activation. */
  actionId?: number;
  /** Press-time River visit/authority snapshot captured before cooldown and revalidation. */
  activation?: AboutActivationToken;
  /** Whether the activation came from keyboard (tracks blur/release from the original press). */
  keyboard?: boolean;
  /** Returns `false` once the originating section, visit, press or authority is no longer current. */
  isCurrent(): boolean;
  /** Called with `true` only when a real leave confirmation modal opens (and `false` when it closes). */
  onModalFocus?: (open: boolean) => void;
}

/**
 * Props for the lazy desktop "Conversations about this" Inspector section (story 3.4).
 * Loaded through `JourneyConversationShell.aboutSection` on desktop main windows only; omitted in
 * detached, phone, tablet, standalone, and browser shells.
 */
export interface AboutSectionProps {
  /** Verified current node identity (server, domain, local nodeId). */
  target: AboutNodeTarget;
  /** Graph live-watch revision for the inspected drive (invalidates edge/collection changes). */
  graphTick?: number;
  /** Drives revision observed by the River view, if tracked. */
  drivesRevision?: number;
  /** Synchronously capture River's current visit ticket, authority generation and action id at press time. */
  onBeginActivation?: () => AboutActivationToken | null;
  /** Open a verified saved Chat Log node inside River (resolves `true` only after transition commits). */
  onOpenSavedNode: (
    target: AboutNodeTarget,
    context?: AboutOpenContext,
  ) => boolean | undefined | Promise<boolean | undefined>;
  /** Surface an inline/River refusal sentence without navigating. */
  onRefuse: (sentence: string) => void;
  /**
   * Optional pre-open guard (e.g. River open-file leave check and Inspector return token) run
   * immediately before opening a verified live conversation row. Returns `false` to abort.
   */
  onBeforeOpen?: (context?: AboutOpenContext) => Promise<boolean>;
  /** Open a verified live conversation row without moving keyboard focus into T3. */
  openAboutRow?: (
    target: { environmentId: string; threadId: string },
    options?: AskAttemptOptions,
  ) => Promise<boolean>;
  /** Queue a callback until held keys release via `keyup` (window blur cancels). */
  afterKeysReleased?: (run: () => void) => () => void;
  /** Increments when the collapsed Inspector facts bar directly activates this section. */
  focusHeadingToken?: number;
}

/** Options scoping a single Ask attempt across lazy imports and store turns (story 3.4). */
export interface AskAttemptOptions {
  /** Monotonic action id scoped to this single Ask attempt. */
  actionId?: number;
  /** Returns `false` if this Ask timed out, was superseded, blurred, or lost authority/target. */
  isCurrent?: () => boolean;
  /** Aborted immediately when the caller cancels or the Ask watchdog expires. */
  signal?: AbortSignal;
  /** Called by the adapter when the attempt is abandoned locally (blur, hide, authority shift) rather than refused. */
  onAbandoned?: () => void;
  /** Called synchronously once pre-IPC checks pass and native open has been dispatched. */
  onDispatched?: () => void;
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
  /** Bar command handlers (desktop / detached shell); absent on the Web UI. */
  commands?: JourneyCommandsShell;
  /** The conversation on the map; absent on the web and in a node's own window. */
  talk?: TalkPort;
  /** Promotion panel door on session folders and saved conversations inside them (main window only). */
  promote?: JourneyPromoteShell;
  /** Conversation opener from a saved conversation's node (desktop / detached shell). */
  conversation?: JourneyConversationShell;
}
