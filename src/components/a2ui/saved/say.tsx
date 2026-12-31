/** What keeper says of a panel that is not where it was said from: in a notice over the window. */
import { toast } from "sonner";
import { goToView } from "@/lib/go-to-view";
import { onPrincipal, principalNow } from "@/lib/keeperbook/session/principal";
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
import { a2uiApp, holdBeside } from "@/lib/stores/a2ui-app";
import { broughtBack, isComing, showOnStone } from "@/lib/stores/a2ui-stone";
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

/** Notices over the window that name a saved state or a drive: dismissed whenever who is signed in changes. */
const ownedToasts = new Set<string>();
let toastSeq = 0;
let watchingPrincipal = false;

function watchPrincipal(): void {
  if (watchingPrincipal) return;
  watchingPrincipal = true;
  onPrincipal(() => {
    for (const id of [...ownedToasts]) toast.dismiss(id);
    ownedToasts.clear();
  });
}

function sayOwned(text: string, options: Parameters<typeof toast>[1] = {}): void {
  watchPrincipal();
  toastSeq += 1;
  const id = `a2ui-saved-${toastSeq}`;
  ownedToasts.add(id);
  const clear = () => {
    ownedToasts.delete(id);
  };
  toast(text, {
    ...options,
    id,
    onDismiss: (shown) => {
      clear();
      options.onDismiss?.(shown);
    },
    onAutoClose: (shown) => {
      clear();
      options.onAutoClose?.(shown);
    },
  });
}

/** What is said of a save whose form was closed meanwhile, or whose panel is gone. */
export function sayLate(text: string): void {
  sayOwned(text, { duration: UNDO_MS });
}

/** How long a new panel may take until it is on the screen, and how often it is looked for. */
const COMES_UP_MS = 600;
const LOOK_MS = 60;

const onScreen = (surfaceId: string): boolean =>
  [...document.querySelectorAll<HTMLElement>("[data-a2ui-drawing]")].some(
    (one) => one.dataset.a2uiDrawing === surfaceId,
  );

/** What `Show` says where the panel went before it was pressed. */
export const GONE_SENTENCE = "This panel is gone.";
/** What `Show` says where a restored panel's batch has not reached this window yet. */
export const COMING_SENTENCE = "This panel is still on its way.";

export interface ShowAction {
  readonly label: string;
  readonly onClick: () => void;
}

/**
 * The way to the panel `surfaceId` where the view in front has no place for panels (the river, a chat): to the
 * stone of agents' surfaces, or without a river to a view that has one. `null` where it came up on the screen
 * by itself.
 */
export async function wayTo(surfaceId: string): Promise<ShowAction | null> {
  for (let waited = 0; waited < COMES_UP_MS; waited += LOOK_MS) {
    if (onScreen(surfaceId)) return null;
    await new Promise((resolve) => setTimeout(resolve, LOOK_MS));
  }
  const show: ShowAction = {
    label: "Show",
    onClick: () => {
      if (a2uiApp().store.getState().surfaces[surfaceId] === undefined) {
        if (isComing(surfaceId)) toast(COMING_SENTENCE, { duration: UNDO_MS, action: show });
        else toast(GONE_SENTENCE);
        return;
      }
      const { registry } = shellRegistryStore.getState();
      const views = presentViews(registry, capabilitiesStore.getState(), hiddenViews());
      const beside = views.find(({ documentArea }) => documentArea === "beside");
      const present = () =>
        panelsStore.getState().presentPanel({ kind: A2UI_PANEL_KIND, surfaceId });
      if (onScreen(surfaceId)) present();
      else if (!showOnStone(surfaceId)) goToView((beside?.id ?? "files") as PrimaryView, present);
    },
  };
  return show;
}

/**
 * What was done, over the window, where the bar or the dialog it was done in is gone; with its way back, or the way
 * to its panel where that is not on the screen.
 */
export async function sayOver({ text, undo, surfaceId }: Notice): Promise<void> {
  const who = principalNow();
  if (undo) {
    sayOwned(text, {
      duration: UNDO_MS,
      action: {
        label: "Undo",
        onClick: once(async () => {
          if (principalNow() === who) await undo();
        }),
      },
    });
    return;
  }
  if (surfaceId !== undefined) broughtBack(surfaceId);
  const show = surfaceId === undefined ? null : await wayTo(surfaceId);
  if (principalNow() !== who) return;
  sayOwned(text, { duration: UNDO_MS, ...(show && { action: show }) });
}

/** `copy` was drawn beside; `name` is the state's. */
export async function sayBeside(name: string, copy: string): Promise<void> {
  const who = principalNow();
  broughtBack(copy);
  const show = await wayTo(copy);
  if (principalNow() !== who) return;
  sayOwned(`“${apart(name)}” is restored beside.`, {
    description: "No agent is listening to the new panel.",
    ...(show && { action: show }),
  });
}

export interface Dismissed {
  /** The slot of keeper's it stood in, `null` for the strip and the stone. */
  readonly slot: string | null;
  /** `Dismiss` was pressed by the keyboard: the focus goes with what is said. */
  readonly byKey: boolean;
  /** What happened, where the person did not do it. */
  readonly what?: string;
}

/** Whether nothing has the focus, or only what the map gives it to for want of anything else. */
const nobodyHasFocus = (): boolean => {
  const { activeElement } = document;
  return (
    activeElement === null ||
    activeElement === document.body ||
    activeElement.hasAttribute("data-focus-home")
  );
};

/** Who took a panel away under the person, in keeper's words. */
const TAKEN = {
  deleted: "Its agent took this panel away.",
  removed_elsewhere: "This panel was removed on another device.",
  evicted: "This panel made room for a newer one.",
} as const;

/** The panel `surfaceId` went while the person stood at it on the stone, and what they hear of it. */
export async function sayTaken(surfaceId: string): Promise<void> {
  const kept = await deviceStates(surfaceId).catch((error: unknown) => {
    logSaved("a2ui.taken", error);
    return null;
  });
  const why = kept && lastOf(kept, surfaceId)?.why;
  // They dismissed it themselves: that is said where they pressed.
  if (why === "dismissed") return;
  const what =
    why === "deleted" || why === "removed_elsewhere" || why === "evicted"
      ? TAKEN[why]
      : "This panel was taken away.";
  await sayDismissed(surfaceId, { slot: null, byKey: false, what });
}

/** After the person's dismissal of `surfaceId`, or as it was taken: where its last state is, and the way back. */
export async function sayDismissed(
  surfaceId: string,
  { slot, byKey, what }: Dismissed,
): Promise<void> {
  const id = `a2ui-dismissed-${surfaceId}`;
  // What was not the person's doing is said first.
  const head = what ?? KEPT_SENTENCE;
  const more = (...parts: (string | null)[]): string | null =>
    [what === undefined ? null : `${KEPT_SENTENCE}.`, ...parts]
      .filter((part) => part !== null)
      .join(" ") || null;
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
    toast(what ?? `The panel is gone, and ${none}`, {
      id,
      duration: UNDO_MS,
      description: what === undefined ? null : none,
    });
    return;
  }
  const room = noLongerKept(before.filter((one) => !savedIn(kept).includes(one)).length);
  const lasting = await whyNoUndo(state);
  if (lasting !== null) {
    // It is there to be read, and no press would bring the panel back.
    toast(head, { id, duration: UNDO_MS, description: more(lasting, room) });
    return;
  }
  // Once it goes, the focus that leaves its button would say it anew.
  let over = false;
  const undo = once(async (withKey: boolean) => {
    over = true;
    toast.dismiss(id);
    try {
      const back = await undoDismissal(state);
      // Made anew it has no slot of its own, and belongs where the dismissed one stood.
      if (slot !== null && back !== surfaceId) holdBeside(back, slot);
      broughtBack(back, slot === null);
      if (withKey) focusBar(back);
    } catch (error: unknown) {
      logSaved("a2ui.dismissed", error);
      toast.error(whyNot(error, "keeper could not bring the panel back."));
    }
  });
  let given = !byKey;
  const say = (duration: number) => {
    if (over) return;
    toast(head, {
      id,
      duration,
      onDismiss: () => {
        over = true;
      },
      description: more(room),
      action: (
        <button
          type="button"
          data-button
          data-action
          ref={(button) => {
            if (button === null || given) return;
            given = true;
            // On the stone the next row has it by now.
            if (nobodyHasFocus()) button.focus();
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
