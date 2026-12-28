/**
 * The words the River map and the "Conversations about this" section speak with each other
 * (story 3.4), types alone. The section is drawn by the agents' feature and shown by the map's
 * Inspector; neither imports the other, so what both name stands here.
 */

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
