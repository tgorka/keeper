/**
 * What a panel kind is to the panel strip (story 124.3, MA/AD-9).
 *
 * The strip (`layout/panel-strip.tsx`) hosts a panel's frame — its header row,
 * fold and close — and draws a `file` itself through the viewer registry. Any
 * other kind it reaches through `src/lib/contributions/panels.tsx`, which binds
 * the kind's component id to a {@link PanelKindBinding} the owning feature
 * writes (`notes/note-panel.tsx`, `layout/task-run-panel.tsx`). This module is
 * the contract between them, and the few words a panel and its kinds share; it
 * imports no feature.
 */
import type { ReactNode } from "react";
import type { IpcError, PanelTargetVm } from "@/lib/ipc/client";

/** What a panel says while it is finding out whether its target is still there. */
export const PANEL_RESOLVING_SENTENCE = "Reading…";

/** What a note panel says when its vault is no longer configured. */
export const PANEL_NO_VAULT_SENTENCE = "The vault this note was in is no longer set up in keeper.";

/** Test id for the sentence a panel renders instead of its target. A slot, so a
 *  test asserts the sentence rather than re-deriving it. */
export const PANEL_REASON_TESTID = "panel-reason";

/** The sentence a panel shows instead of its target. */
export function PanelReason({ reason }: { reason: string }) {
  return (
    <p
      data-testid={PANEL_REASON_TESTID}
      className="px-4 py-3 text-muted-foreground text-sm"
      role="status"
    >
      {reason}
    </p>
  );
}

/** Structural guard for the IpcError envelope surfaced on a rejection. */
export function isIpcError(value: unknown): value is IpcError {
  return (
    typeof value === "object" &&
    value !== null &&
    "code" in value &&
    typeof value.code === "string" &&
    "message" in value &&
    typeof value.message === "string"
  );
}

/** What a kind's body is handed by the frame. */
export interface PanelKindBodyProps<R> {
  panelId: string;
  /** Always of this kind. */
  target: PanelTargetVm;
  /** This kind's resolution hook's answer for this panel. */
  resolution: R | null;
  /** The panel's controls, non-null only when {@link PanelKindBinding.ownsRow} said so. */
  frame: ReactNode;
}

/**
 * One panel kind, as a feature contributes it.
 *
 * Methods rather than function properties, so a table can hold kinds whose
 * resolutions differ (`R` is erased there; each kind only ever sees its own).
 */
export interface PanelKindBinding<R> {
  /**
   * Called by the frame for **every** panel, every render, in the binding
   * table's fixed order — the rules of hooks hold across a retarget from one
   * kind to another — and answering `null` unless `target` is this kind.
   */
  useResolution(target: PanelTargetVm | null, folded: boolean): R | null;
  /** The panel's name, or `null` for the kind's declared fallback name. */
  name(target: PanelTargetVm, resolution: R | null): string | null;
  /** Whether the body draws the panel's header row, and so takes its controls. */
  ownsRow(resolution: R | null): boolean;
  /** Whether the frame's own row names the panel as a heading (a run's report). */
  readonly heading: boolean;
  /** The body; its element type is the kind's own, so a retarget within the kind keeps it. */
  body(props: PanelKindBodyProps<R>): ReactNode;
}
