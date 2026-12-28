/**
 * What keeper's bar at an agent's panel does with saved states on this device (D-125): keep the present one,
 * list the kept, look into one, draw one beside or in its panel's place, and take that back.
 *
 * Rust decides all of it (`a2ui.state_check` says what may be drawn and where); this orders the calls. What
 * the person typed is handed to Rust before every step that puts a state by, so it goes with it. Nothing a
 * state holds is logged, nor a name, a title or a path.
 */

import type {
  KeptPanel,
  StateCheckOutput,
  StateExportOutput,
  SurfaceRestoreOutput,
} from "@/lib/core/gen/modules/a2ui";
import { reportFrontendError } from "@/lib/crash-report";
import { isA2uiCallError } from "@/lib/ipc/a2ui-call-error";
import { keptName } from "@/lib/stores/a2ui/saved-names";
import { a2uiApp, a2uiCall } from "@/lib/stores/a2ui-app";
import { draftToTyped, secretDraftPathsOf } from "@/lib/stores/a2ui-mirror";

/** How long a state stays on this device, as `a2uiKeptTtlMs` has it. */
export const KEPT_SENTENCE = "Kept on this device for 30 days";

/** One state kept on this device. */
export interface DeviceState {
  readonly from: "device";
  readonly id: string;
  /** What happened, in keeper's words. */
  readonly name: string;
  readonly at: Date;
  readonly why: KeptPanel["why"];
  readonly panelId: string;
  /** The surface it was. */
  readonly surfaceId: string;
  /** The panel's title then: an agent's text. */
  readonly title: string | null;
  /** The surfaces it can take the place of. */
  readonly here: readonly string[];
  /** What the person typed and had not sent is in it. */
  readonly typed: boolean;
}

export interface DeviceStates {
  /** The panel asked for, where one is known. */
  readonly panelId: string | null;
  /** Newest first. */
  readonly states: readonly DeviceState[];
  /** How many kept states with the person's typed text a bound took. */
  readonly typedDropped: number;
}

/** The kept states of the panel `surfaceId` shows or showed; of every panel for `null`. */
export async function deviceStates(surfaceId: string | null): Promise<DeviceStates> {
  const list = await a2uiCall(
    "a2ui.kept_list",
    surfaceId === null ? {} : { surface_id: surfaceId },
  );
  return {
    panelId: list.panel_id ?? null,
    states: list.kept.map((kept) => ({
      from: "device",
      id: kept.kept_id,
      name: keptName(kept.why),
      at: new Date(kept.kept_at_ms),
      why: kept.why,
      panelId: kept.panel_id,
      surfaceId: kept.surface_id,
      title: kept.title ?? null,
      here: kept.here,
      typed: kept.has_typed === true,
    })),
    typedDropped: list.typed_dropped ?? 0,
  };
}

/** Whether something is typed on the panel that was not sent and may be saved. */
export function hasTyped(surfaceId: string): boolean {
  const app = a2uiApp();
  const entry = app.store.getState().surfaces[surfaceId];
  if (entry === undefined) return false;
  const typed = draftToTyped(app.draft(surfaceId), secretDraftPathsOf(entry.components));
  return Object.keys(typed).length > 0;
}

/** Hands what is typed to Rust; whether it has all of it. */
async function typedIsKept(surfaceId: string): Promise<boolean> {
  const app = a2uiApp();
  return !app.hasPendingTyped(surfaceId) || (await app.flushTyped(surfaceId));
}

/** The present state as a file's text. Typed text goes in by the person's choice alone. */
export async function exported(
  surfaceId: string,
  { typed, secluded }: { typed: boolean; secluded: boolean },
): Promise<StateExportOutput> {
  if (typed && !(await typedIsKept(surfaceId))) throw new NotSaved("typed_unread");
  return a2uiCall("a2ui.state_export", {
    surface_id: surfaceId,
    ...(typed && { include_typed: true }),
    ...(secluded && { tags: ["private"] }),
  });
}

export interface KeptNow {
  readonly id: string;
  /** What is typed could not be put by with it. */
  readonly withoutTyped: boolean;
}

/** Keeps the present state on this device; the panel stays as it is. */
export async function keepHere(surfaceId: string): Promise<KeptNow> {
  const withTyped = await typedIsKept(surfaceId);
  const kept = await a2uiCall("a2ui.state_keep", { surface_id: surfaceId });
  return { id: kept.kept_id, withoutTyped: !withTyped };
}

/** What a saved state is drawn from: a file's text or a kept state. */
export type StateSource = { readonly text: string } | { readonly kept_id: string };

export const checked = (source: StateSource): Promise<StateCheckOutput> =>
  a2uiCall("a2ui.state_check", { ...source });

/** Draws it as a new panel; nobody listens to that one. */
export const restoredBeside = (source: StateSource): Promise<SurfaceRestoreOutput> =>
  a2uiCall("a2ui.surface_restore", { ...source });

/**
 * Draws it in the place of `surfaceId`. The present state is put by first, with what is typed on it; where
 * that cannot be, nothing is replaced.
 */
export async function restoredHere(
  source: StateSource,
  surfaceId: string,
): Promise<SurfaceRestoreOutput> {
  if (!(await typedIsKept(surfaceId))) throw new NotSaved("typed_unkept");
  return a2uiCall("a2ui.surface_restore", { ...source, here: surfaceId });
}

/** Brings back what the person has just dismissed: the surface it is in now, or `null` where nothing is kept. */
export async function undoDismissal(state: DeviceState): Promise<string> {
  const here = state.here.includes(state.surfaceId) ? { here: state.surfaceId } : {};
  const answer = await a2uiCall("a2ui.surface_restore", { kept_id: state.id, ...here });
  return answer.surface_id;
}

/** The state the dismissal of `surfaceId` left. */
export async function dismissedState(surfaceId: string): Promise<DeviceState | null> {
  const { states } = await deviceStates(surfaceId);
  const last = states.find((one) => one.surfaceId === surfaceId);
  return last?.why === "dismissed" ? last : null;
}

// ── Why not ─────────────────────────────────────────────────────────────────────────────────────

/** A step this window refuses by itself. */
export class NotSaved extends Error {
  readonly why: "typed_unread" | "typed_unkept";
  constructor(why: NotSaved["why"]) {
    super(why);
    this.name = "NotSaved";
    this.why = why;
  }
}

const WHY: Readonly<Record<string, string>> = {
  typed_unread: "keeper could not read what you typed. Try again, or save without it.",
  typed_unkept: "Couldn’t keep what you typed. Nothing was replaced.",
  a2ui_kept_bytes: "Couldn’t keep the current state. Nothing was replaced.",
  a2ui_surface_limit:
    "As many agent surfaces are open as keeper holds. Dismiss one, then restore this state.",
  a2ui_unknown_kept: "This state is no longer kept.",
  a2ui_unknown_surface: "This panel is gone.",
  a2ui_other_panel: "This state is another panel’s, so it can only be restored beside.",
  a2ui_saved_newer: "Saved by a newer keeper. Update keeper to restore it.",
  a2ui_saved_damaged: "This saved state is damaged, so it cannot be restored.",
  a2ui_saved_bytes: "This file is too large to be a saved state.",
  a2ui_typed_owner_changed: "Somebody else is signed in now. Try again.",
  a2ui_typed_owner_unknown: "keeper does not know who is signed in, so what was typed waits.",
  locked: "keeper is locked.",
};

/** The reason `error` was refused with. */
const reasonOf = (error: unknown): string | null =>
  error instanceof NotSaved ? error.why : isA2uiCallError(error) ? error.reason : null;

/** Why it was not done, in keeper's words. */
export const whyNot = (error: unknown, fallback: string): string =>
  WHY[reasonOf(error) ?? ""] ?? fallback;

/** Why a saved state is not drawn; `null` for one that is. */
export function whyNotDrawn({ drawable, reason }: StateCheckOutput): string | null {
  if (drawable) return null;
  return (
    WHY[reason ?? ""] ?? "keeper does not draw this state, for it does not pass keeper’s checks."
  );
}

/** A failure in keeper's log: its code and reason, never its message, which may name a file or a value. */
export function logSaved(source: string, error: unknown): void {
  const told = isA2uiCallError(error)
    ? `${error.code} ${error.reason}`
    : error instanceof Error
      ? error.name
      : typeof error;
  reportFrontendError(source, new Error(told), null);
}
