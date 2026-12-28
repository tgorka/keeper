/** What keeper says of a panel that is not where it was said from: in a notice over the window. */
import { toast } from "sonner";
import { goToView } from "@/lib/go-to-view";
import { apart } from "@/lib/stores/a2ui/saved-names";
import {
  deviceStates,
  KEPT_SENTENCE,
  lastOf,
  logSaved,
  noLongerKept,
  savedIn,
  undoDismissal,
  whyNot,
  whyNoUndo,
} from "@/lib/stores/a2ui/saved-states";
import { holdBeside } from "@/lib/stores/a2ui-app";
import { A2UI_PANEL_KIND } from "@/lib/stores/a2ui-transport";
import { capabilitiesStore } from "@/lib/stores/capabilities";
import { hiddenViews } from "@/lib/stores/hidden-views";
import { panelsStore } from "@/lib/stores/panels";
import type { PrimaryView } from "@/lib/stores/primary-view";
import { presentViews, shellRegistryStore } from "@/lib/stores/shell-registry";
import { focusBar, savedBefore } from "./open-bars";
import type { Notice } from "./panel-bar";

/** Long enough to be read, reached and pressed; it waits while the pointer or the focus is on it. */
const UNDO_MS = 12_000;

/** Runs it at the first press alone: a notice can be pressed still while it fades. */
function once<Args extends unknown[]>(run: (...args: Args) => Promise<void>) {
  let pressed = false;
  return (...args: Args): void => {
    if (pressed) return;
    pressed = true;
    void run(...args);
  };
}

/** What is said of a save whose form was closed meanwhile, or whose panel is gone. */
export function sayLate(text: string): void {
  toast(text, { duration: UNDO_MS });
}

/** How long a new panel may take until it is on the screen, and how often it is looked for. */
const COMES_UP_MS = 600;
const LOOK_MS = 60;

const onScreen = (surfaceId: string): boolean =>
  [...document.querySelectorAll<HTMLElement>("[data-a2ui-drawing]")].some(
    (one) => one.dataset.a2uiDrawing === surfaceId,
  );

export interface ShowAction {
  readonly label: string;
  readonly onClick: () => void;
}

/**
 * The way to the panel `surfaceId` where the view in front has no place for panels (the river, a chat); `null`
 * where it came up on the screen by itself.
 */
export async function wayTo(surfaceId: string): Promise<ShowAction | null> {
  for (let waited = 0; waited < COMES_UP_MS; waited += LOOK_MS) {
    if (onScreen(surfaceId)) return null;
    await new Promise((resolve) => setTimeout(resolve, LOOK_MS));
  }
  return {
    label: "Show",
    onClick: () => {
      const { registry } = shellRegistryStore.getState();
      const views = presentViews(registry, capabilitiesStore.getState(), hiddenViews());
      const beside = views.find(({ documentArea }) => documentArea === "beside");
      const present = () =>
        panelsStore.getState().presentPanel({ kind: A2UI_PANEL_KIND, surfaceId });
      if (onScreen(surfaceId)) present();
      else goToView((beside?.id ?? "files") as PrimaryView, present);
    },
  };
}

/**
 * What was done, over the window, where the bar or the dialog it was done in is gone; with its way back, or the way
 * to its panel where that is not on the screen.
 */
export async function sayOver({ text, undo, surfaceId }: Notice): Promise<void> {
  if (undo) {
    toast(text, { duration: UNDO_MS, action: { label: "Undo", onClick: once(undo) } });
    return;
  }
  const show = surfaceId === undefined ? null : await wayTo(surfaceId);
  toast(text, { duration: UNDO_MS, ...(show && { action: show }) });
}

/** `copy` was drawn beside; `name` is the state's. */
export async function sayBeside(name: string, copy: string): Promise<void> {
  const show = await wayTo(copy);
  toast(`“${apart(name)}” is restored beside.`, {
    description: "No agent is listening to the new panel.",
    ...(show && { action: show }),
  });
}

export interface Dismissed {
  /** The slot of keeper's it stood in, `null` for the strip. */
  readonly slot: string | null;
  /** `Dismiss` was pressed by the keyboard: the focus goes with what is said. */
  readonly byKey: boolean;
}

/** After the person's dismissal of `surfaceId`: where its last state is, and the way back. */
export async function sayDismissed(surfaceId: string, { slot, byKey }: Dismissed): Promise<void> {
  const before = savedBefore(surfaceId);
  const kept = await deviceStates(surfaceId).catch((error: unknown) => {
    logSaved("a2ui.dismissed", error);
    return null;
  });
  const state = kept && lastOf(kept, surfaceId);
  if (!kept || !state) {
    // Nothing is said to be kept that is not, and nothing is lost in silence.
    const none = kept
      ? "keeper has no last state of it."
      : "keeper could not look for its last state.";
    toast(`The panel is gone, and ${none}`, { duration: UNDO_MS });
    return;
  }
  const room = noLongerKept(before.filter((one) => !savedIn(kept).includes(one)).length);
  const lasting = await whyNoUndo(state);
  if (lasting !== null) {
    // It is there to be read, and no press would bring the panel back.
    const description = [lasting, room].filter((part) => part !== null).join(" ");
    toast(KEPT_SENTENCE, { duration: UNDO_MS, description });
    return;
  }
  const id = `a2ui-dismissed-${surfaceId}`;
  // Once it goes, the focus that leaves its button would say it anew.
  let over = false;
  const undo = once(async (withKey: boolean) => {
    over = true;
    toast.dismiss(id);
    try {
      const back = await undoDismissal(state);
      // Made anew it has no slot of its own, and belongs where the dismissed one stood.
      if (slot !== null && back !== surfaceId) holdBeside(back, slot);
      if (withKey) focusBar(back);
    } catch (error: unknown) {
      logSaved("a2ui.dismissed", error);
      toast.error(whyNot(error, "keeper could not bring the panel back."));
    }
  });
  let given = !byKey;
  const say = (duration: number) => {
    if (over) return;
    toast(KEPT_SENTENCE, {
      id,
      duration,
      onDismiss: () => {
        over = true;
      },
      description: room,
      action: (
        <button
          type="button"
          data-button
          data-action
          ref={(button) => {
            if (button === null || given) return;
            given = true;
            button.focus();
          }}
          // sonner waits for the pointer alone.
          onFocus={() => say(Number.POSITIVE_INFINITY)}
          onBlur={() => say(UNDO_MS)}
          onClick={(event) => undo(event.detail === 0)}
        >
          Undo
        </button>
      ),
    });
  };
  say(UNDO_MS);
}
