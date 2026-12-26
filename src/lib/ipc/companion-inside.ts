/**
 * T3 Code's client inside keeper's window (AA/AD-7, D-120): the shell lays a native view of its own over
 * a rectangle of this page. The page says where that is and what it goes to; it never learns an address,
 * a code, an origin, a query or a title. For keeper's main window alone, on Linux.
 */
import { listen } from "@tauri-apps/api/event";
import { invoke } from "@/lib/ipc/client";
import type { CompanionInsideLeaveVm } from "@/lib/ipc/gen/CompanionInsideLeaveVm";
import type { CompanionInsideState } from "@/lib/ipc/gen/CompanionInsideState";
import type { CompanionInsideVm } from "@/lib/ipc/gen/CompanionInsideVm";
import type { CompanionNeedPressVm } from "@/lib/ipc/gen/CompanionNeedPressVm";

export type { CompanionInsideLeaveVm, CompanionInsideVm };

/** What the view goes to: `companion_open`'s own input rules. Nothing named: as it was. */
export interface CompanionTarget {
  threadId?: string;
  environmentId?: string;
  /** Filled in as a draft and never sent; empty is a new conversation with nothing in it. */
  prompt?: string;
  workflowRunId?: string;
  workflowQuestionId?: string;
}

const STATES: readonly CompanionInsideState[] = ["none", "starting", "ready", "failed"];

/** In CSS pixels of this page. `shown: false` hides the view and keeps its page. */
export interface CompanionInsideRect {
  x: number;
  y: number;
  width: number;
  height: number;
  shown: boolean;
}

/** Said with a {@link CompanionInsideVm} on every change. */
export const COMPANION_INSIDE_EVENT = "companion://inside";
/** The person pressed a way out inside the view; this page has the focus already. */
export const COMPANION_INSIDE_LEAVE_EVENT = "companion://inside-leave";

export const NO_VIEW: CompanionInsideVm = {
  state: "none",
  place: "inside",
  threadId: null,
  environmentId: null,
};

const idOf = (value: unknown) => (typeof value === "string" && value !== "" ? value : null);

/** What the shell said, read as the contract has it: anything else is no view. */
function vmOf(raw: unknown): CompanionInsideVm {
  if (typeof raw !== "object" || raw === null) return NO_VIEW;
  const said = raw as Partial<Record<keyof CompanionInsideVm, unknown>>;
  const state = STATES.find((one) => one === said.state);
  if (state === undefined) return NO_VIEW;
  return {
    state,
    place: said.place === "window" ? "window" : "inside",
    threadId: idOf(said.threadId),
    environmentId: idOf(said.environmentId),
  };
}

/**
 * End the separate window, make the view or keep it, and go to `target` there. Answers whether it is
 * open; rejects with the Core API's `CoreError`, whose `message` says why not.
 */
export async function companionInsideOpen(target: CompanionTarget = {}): Promise<boolean> {
  return await invoke<boolean>("companion_inside_open", { ...target });
}

export async function companionInsidePlace(place: CompanionInsideRect): Promise<void> {
  await invoke<void>("companion_inside_place", { ...place });
}

/** The keyboard goes into the view. */
export async function companionInsideFocus(): Promise<void> {
  await invoke<void>("companion_inside_focus");
}

/** Give the conversation a window of its own, with the same live view where the shell can move it. */
export async function companionInsideDetach(): Promise<boolean> {
  return await invoke<boolean>("companion_inside_detach");
}

export async function companionInsideState(): Promise<CompanionInsideVm> {
  return vmOf(await invoke<unknown>("companion_inside_state"));
}

/** Hear every change of the view, and the way out of it; resolves with an unlisten function. */
export async function listenCompanionInside(
  onChange: (vm: CompanionInsideVm) => void,
  onLeave: (leave: CompanionInsideLeaveVm) => void,
): Promise<() => void> {
  const offChange = await listen<unknown>(COMPANION_INSIDE_EVENT, ({ payload }) =>
    onChange(vmOf(payload)),
  );
  try {
    const offLeave = await listen<unknown>(COMPANION_INSIDE_LEAVE_EVENT, ({ payload }) => {
      const said = (typeof payload === "object" && payload !== null ? payload : {}) as Partial<
        Record<keyof CompanionInsideLeaveVm, unknown>
      >;
      onLeave({ back: said.back === true, shrink: said.shrink === true });
    });
    return () => {
      offChange();
      offLeave();
    };
  } catch (raw: unknown) {
    offChange();
    throw raw;
  }
}

/** The person pressed a notice of keeper's that an agent needs them. */
export const COMPANION_NEED_PRESSED_EVENT = "companion://need-pressed";

/** Hear each press on such a notice; of several conversations it names none. */
export async function listenNeedPressed(
  onPressed: (target: Pick<CompanionTarget, "threadId" | "environmentId">) => void,
): Promise<() => void> {
  return await listen<unknown>(COMPANION_NEED_PRESSED_EVENT, ({ payload }) => {
    const said = (typeof payload === "object" && payload !== null ? payload : {}) as Partial<
      Record<keyof CompanionNeedPressVm, unknown>
    >;
    const [threadId, environmentId] = [idOf(said.threadId), idOf(said.environmentId)];
    if (threadId === null) onPressed({});
    else onPressed({ threadId, ...(environmentId === null ? {} : { environmentId }) });
  });
}

/** keeper's window comes forward: what the person pressed opens in it. */
export async function companionForward(): Promise<void> {
  await invoke<void>("companion_forward");
}

/** Whether keeper tells the person when an agent needs them. */
export async function companionTellGet(): Promise<boolean> {
  return await invoke<boolean>("companion_tell_get");
}

export async function companionTellSet(on: boolean): Promise<void> {
  await invoke<void>("companion_tell_set", { on });
}
