/**
 * The seam between the webview's A2UI mirror and the store that owns every surface (A2UI/AD-12).
 *
 * Rust's `keeper-a2ui` owns surfaces, state and actions (INV-4). The webview reaches it through two
 * things only: a call to one `a2ui.*` operation, and a stream of {@link A2uiBatchVm}es. The app
 * implements this over keeper's Core API (`a2ui-core-transport.ts`, KD/AD-2); tests and the dev
 * probe use the in-memory fake (`a2ui-memory-transport.ts`).
 *
 * The operation inputs and outputs mirror `keeper-a2ui-api`'s `op.rs` in its `snake_case`.
 *
 * This module imports no `@a2ui/*`: only `src/components/a2ui/**` may (A2UI/AD-13).
 */
import type {
  KeptListInput,
  KeptListOutput,
  KeptRemoveInput,
  KeptRemoveOutput,
  SaveAskClearInput,
  SaveAskClearOutput,
  StateCheckInput,
  StateCheckOutput,
  StateExportInput,
  StateExportOutput,
  StateKeepInput,
  StateKeepOutput,
  SurfaceRestoreInput,
  SurfaceRestoreOutput,
} from "@/lib/core/gen/modules/a2ui";
import type { A2uiBatchVm } from "@/lib/ipc/gen/A2uiBatchVm";
import type { A2uiPanelKind } from "@/lib/ipc/gen/A2uiPanelKind";

/** The catalog id this renderer draws; a surface naming another shows that keeper needs an update. */
export const A2UI_CATALOG_ID = "keeper:a2ui/v1";

/**
 * The graph catalog an agent may draw from (RJ/AD-6): v1's primitives plus the reference components
 * keeper resolves itself. Rust's `keeper_a2ui_api::GRAPH_CATALOG_ID`.
 */
export const A2UI_GRAPH_CATALOG_ID = "keeper:graph/v1";

/** Every catalog this keeper draws; Rust also says, per batch, when a digest is not one of its. */
export const A2UI_KNOWN_CATALOG_IDS: readonly string[] = [A2UI_CATALOG_ID, A2UI_GRAPH_CATALOG_ID];

/** The event of the system action a person's dismissal appends (`keeper-a2ui-api`'s `DISMISSED_EVENT`). */
export const A2UI_DISMISSED_EVENT = "surface_dismissed";

/** The source of that action: keeper's own chrome (`keeper-a2ui-api`'s `CHROME_SOURCE`). */
export const A2UI_CHROME_SOURCE = "$keeper_chrome";

/** The panel kind the `a2ui` module contributes: one panel shows one surface (A2UI/AD-13). */
export const A2UI_PANEL_KIND: A2uiPanelKind = "a2ui";

export {
  A2UI_LOCKED_REASON,
  A2UI_TYPED_OWNER_CHANGED_REASON,
  A2UI_TYPED_OWNER_UNKNOWN_REASON,
  A2UI_UNKNOWN_SURFACE_REASON,
  type A2uiCallError,
  isA2uiCallError,
} from "@/lib/ipc/a2ui-call-error";

/** `a2ui.action_emit`'s input: the person used a component. */
export interface A2uiActionEmitInput {
  surface_id: string;
  /** The ULID the webview minted; a second emit with it answers the first outcome. */
  action_id: string;
  source_component_id: string;
  event: string;
  /** The action's explicitly bound context, and nothing else. */
  context: Record<string, unknown>;
  /**
   * Optional Rust-issued account and panel document turn token from `a2ui.typed_get`, required
   * when the action reads from `/draft` and verified atomically before appending.
   */
  turn?: number;
}

/** `a2ui.action_emit`'s answer, identical on a replay. */
export interface A2uiActionEmitOutput {
  action_id: string;
  at_ms: number;
}

/** `a2ui.state_get`'s input. */
export interface A2uiStateGetInput {
  surface_id: string;
  owner_token?: string;
  /** A pointer under `/state`; absent for the whole `/state`. */
  path?: string;
}

/** `a2ui.state_get`'s answer. */
export interface A2uiStateGetOutput {
  surface_id: string;
  revision: number;
  /** The value at the path; `null` where there is none. */
  value: unknown;
}

/** The input of an operation on one surface (`a2ui.surface_delete`). */
export interface A2uiSurfaceInput {
  surface_id: string;
  owner_token?: string;
}

/** `a2ui.surface_delete`'s answer. */
export interface A2uiSurfaceDeleteOutput {
  surface_id: string;
}

/** `a2ui.typed_keep`'s input: durably persist unsent `/draft/...` text on this device alone. */
export interface A2uiTypedKeepInput {
  surface_id: string;
  typed: Record<string, unknown>;
  /** Required Rust-issued turn token from `a2ui.typed_get` for the active account and panel generation. */
  turn: number;
}

/** `a2ui.typed_keep`'s answer, returned only after durable disk commit. */
export interface A2uiTypedKeepOutput {
  surface_id: string;
  turn: number;
  erasure_pending?: boolean;
}

/** `a2ui.typed_get`'s input: read this account's unsent `/draft/...` text for a live panel. */
export interface A2uiTypedGetInput {
  surface_id: string;
}

/** `a2ui.typed_get`'s answer. */
export interface A2uiTypedGetOutput {
  surface_id: string;
  typed: Record<string, unknown>;
  turn: number;
}

/** The operations the webview calls, with their inputs and outputs. */
export interface A2uiCalls {
  "a2ui.action_emit": { input: A2uiActionEmitInput; output: A2uiActionEmitOutput };
  "a2ui.state_get": { input: A2uiStateGetInput; output: A2uiStateGetOutput };
  "a2ui.surface_delete": { input: A2uiSurfaceInput; output: A2uiSurfaceDeleteOutput };
  "a2ui.typed_keep": { input: A2uiTypedKeepInput; output: A2uiTypedKeepOutput };
  "a2ui.typed_get": { input: A2uiTypedGetInput; output: A2uiTypedGetOutput };
  // Saved states (D-125), as the catalogue has them: only keeper's own bar calls these.
  "a2ui.state_export": { input: StateExportInput; output: StateExportOutput };
  "a2ui.state_check": { input: StateCheckInput; output: StateCheckOutput };
  "a2ui.surface_restore": { input: SurfaceRestoreInput; output: SurfaceRestoreOutput };
  "a2ui.state_keep": { input: StateKeepInput; output: StateKeepOutput };
  "a2ui.kept_list": { input: KeptListInput; output: KeptListOutput };
  "a2ui.kept_remove": { input: KeptRemoveInput; output: KeptRemoveOutput };
  "a2ui.save_ask_clear": { input: SaveAskClearInput; output: SaveAskClearOutput };
}

/** Metadata passed with each batch delivered by {@link A2uiTransport.subscribe}. */
export interface A2uiSubscribeBatchMeta {
  /**
   * Whether this batch belongs to an underlying watch stream's opening replay (either the initial
   * opening or an automatic reconnect after `fell_behind`), before that watch's opening boundary.
   */
  opening: boolean;
  /**
   * Monotonic identifier of the underlying watch stream's opening pass (when known), paired with
   * the `openingId` passed to `onOpeningComplete` so aborted reconnects cannot leak stale surface
   * ids into a later opening pass.
   */
  openingId?: number;
}

/** What the mirror needs from the store: one call, and one stream of batches. */
export interface A2uiTransport {
  call<K extends keyof A2uiCalls>(
    operation: K,
    input: A2uiCalls[K]["input"],
  ): Promise<A2uiCalls[K]["output"]>;
  /**
   * Delivers one full batch per live surface first, then every later batch; returns the
   * unsubscribe.
   *
   * The signature is synchronous while the shell's `invoke` is not, so an implementation may start
   * asynchronously: it returns the unsubscribe at once and delivers once its channel is open. It
   * then owes three things the caller cannot see: a start that fails is reported by the
   * implementation itself through `logFailure("a2ui.subscribe")` (nobody awaits it); an
   * unsubscribe before the start completes closes the channel once it opens; and no batch reaches
   * `onBatch` after the unsubscribe, however late it arrives. The mirror ignores such a batch too
   * (`createA2uiMirror`'s `start`), and the in-memory fake's `startAsync` mode behaves this way.
   *
   * `onOpened` marks the initial opening boundary: it is called once, right after the last of the
   * opening batches (one per surface live when the subscription opened) has reached `onBatch`, and
   * at once when there were none. Every batch after it is a live change. Never called after the
   * unsubscribe or when the start fails. Transports that reconnect automatically (e.g. after
   * `fell_behind`) propagate per-watch opening status via `meta.opening` without firing `onOpened`
   * a second time, and signal each watch stream's opening completion via `onOpeningComplete`.
   *
   * `onFailed` is called once when the start fails (after the implementation logged it): no
   * opening will come. Never called after the unsubscribe.
   *
   * `onOpeningComplete` is called once per underlying watch stream right when that stream's opening
   * boundary completes (initial opening and every automatic reconnect), allowing callers to
   * reconcile surfaces absent from that opening set while keeping `onOpened` strictly one-shot.
   */
  subscribe(
    onBatch: (batch: A2uiBatchVm, meta?: A2uiSubscribeBatchMeta) => void,
    onOpened?: () => void,
    onFailed?: (error: unknown) => void,
    onOpeningComplete?: (openingId?: number) => void,
  ): () => void;
}
