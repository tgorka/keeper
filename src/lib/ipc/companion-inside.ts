/**
 * T3 Code's client inside keeper's window (AA/AD-7, D-119): the shell lays a native view of its own over
 * a rectangle of this page. The page says where that is and what it goes to; it never learns an address,
 * a code, an origin, a query or a title. For keeper's main window alone, on Linux.
 */
import { listen } from "@tauri-apps/api/event";
import { invoke } from "@/lib/ipc/client";

/** What the view goes to: `companion_open`'s own input rules. Nothing named: as it was. */
export interface CompanionTarget {
  threadId?: string;
  environmentId?: string;
  /** Filled in as a draft and never sent; empty is a new conversation with nothing in it. */
  prompt?: string;
  workflowRunId?: string;
  workflowQuestionId?: string;
}

const STATES = ["none", "starting", "ready", "failed"] as const;
export type CompanionInsideState = (typeof STATES)[number];

export interface CompanionInsideVm {
  state: CompanionInsideState;
  /** In keeper's own window, or the same live view in a window of its own. */
  place: "inside" | "window";
  threadId: string | null;
  /** The one in T3's address, for this device's own server too. */
  environmentId: string | null;
}

/** In CSS pixels of this page. `shown: false` hides the view and keeps its page. */
export interface CompanionInsidePlace {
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

export interface CompanionInsideLeave {
  /** Shift+F6: to what stands before the view; F6 goes to what stands after it. */
  back: boolean;
  /** Shift+F11: the view is to be put away, too. */
  shrink: boolean;
}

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

export async function companionInsidePlace(place: CompanionInsidePlace): Promise<void> {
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
  onLeave: (leave: CompanionInsideLeave) => void,
): Promise<() => void> {
  const offChange = await listen<unknown>(COMPANION_INSIDE_EVENT, ({ payload }) =>
    onChange(vmOf(payload)),
  );
  try {
    const offLeave = await listen<unknown>(COMPANION_INSIDE_LEAVE_EVENT, ({ payload }) => {
      const said = (typeof payload === "object" && payload !== null ? payload : {}) as Partial<
        Record<keyof CompanionInsideLeave, unknown>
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
