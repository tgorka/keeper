/**
 * The page's half of the native wet layer (KB/AD-7, KB/AD-16): {@link NativeWetInk} over the
 * `wet_ink` command. Only keeper on Android has the layer; everywhere else, and where the device's
 * front buffer fails, {@link nativeWetInk} answers `null` and the page draws the wet stroke.
 */
import { logFailure } from "@/lib/failure";
import { listenWetInk, wetInk } from "@/lib/ipc/client";
import type { WetInkStateVm } from "@/lib/ipc/gen/WetInkStateVm";
import type { WetInkStepVm } from "@/lib/ipc/gen/WetInkStepVm";
import type { NativeWetInk, WetInkStyle } from "./wet-ink";

/** Words to the layer go out one after another: the shell runs two at once in either order. */
let line: Promise<unknown> = Promise.resolve();

/** The page the one layer belongs to. A page that opened later has taken it from the one before. */
let holder: { heard(): void; tell(): void } | null = null;

/** How the layer stands, as far as its newest word says. */
let layer: WetInkStateVm = { on: false, seq: 0 };

/** The one subscription to what the layer says of itself, for as long as the window lives. */
let hearing: Promise<boolean> | null = null;

/** Answers and events travel different ways: an older word never undoes a newer one. */
function hear(state: WetInkStateVm): void {
  if (state.seq >= layer.seq) {
    layer = state;
    holder?.heard();
  }
}

function listening(): Promise<boolean> {
  hearing ??= listenWetInk(hear).then(
    () => true,
    (raw: unknown) => {
      logFailure("keeperbook.wetInkState")(raw);
      hearing = null;
      return false;
    },
  );
  return hearing;
}

/** Whether the layer could draw when it had heard `step`. */
function say(step: WetInkStepVm): Promise<boolean> {
  const answer = line
    .then(() => wetInk(step))
    .then((state) => {
      hear(state);
      return state.on;
    });
  line = answer.catch(logFailure("keeperbook.wetInk"));
  return answer.catch(() => false);
}

function lookOf(style: WetInkStyle): WetInkStepVm {
  return {
    kind: "look",
    look: {
      pen: style.pen === null ? null : { ...style.pen },
      area: { ...style.area },
      holes: style.holes.map((hole) => ({ ...hole })),
      ratio: window.devicePixelRatio,
    },
  };
}

/**
 * Puts the native layer up for the page that asks, or answers `null` where the page draws the wet
 * stroke itself. The layer draws nothing before the first `setStyle`. Never rejects.
 */
export async function nativeWetInk(): Promise<NativeWetInk | null> {
  /** Asked for: words go to the layer. */
  let up = true;
  /** The last style, how many were sent, and whether the layer has the last one. */
  let style: WetInkStyle | null = null;
  let sent = 0;
  let taken = false;
  let sending = false;
  /** The layer's state when the last style went out: it is sent again once for each newer one, never in a circle. */
  let askedAt = -1;

  const listeners = new Set<() => void>();

  const self = {
    tell: () => {
      for (const listener of [...listeners]) {
        listener();
      }
    },
    /** The layer came back by itself, from behind another app: it is given the style it may have missed. */
    heard: () => {
      if (up && layer.on && !taken && !sending && style && layer.seq !== askedAt) {
        send(style);
      }
      self.tell();
    },
  };
  const mine = () => up && holder === self;

  const send = (next: WetInkStyle): void => {
    style = next;
    sent += 1;
    const own = sent;
    taken = false;
    sending = true;
    askedAt = layer.seq;
    void say(lookOf(next)).then((on) => {
      if (own === sent) {
        sending = false;
        taken = on;
        self.heard();
      }
    });
  };

  const last = holder;
  holder = self;
  last?.tell();
  // Without its later words nobody would know when the layer goes: then it is not used at all.
  const heard = await listening();
  if (!heard || holder !== self || !(await say({ kind: "start" })) || holder !== self) {
    return null;
  }

  return {
    get drawing() {
      // A look without a pen is taken too, and draws nothing.
      return mine() && layer.on && taken && style?.pen != null;
    },
    subscribe: (listener) => {
      listeners.add(listener);
      return () => void listeners.delete(listener);
    },
    setStyle: (next) => {
      // A page that was hidden let the layer go and takes it again, unless another page has it.
      if (!up && holder === null) {
        up = true;
        holder = self;
        void say({ kind: "start" }).then((on) => {
          if (!on && holder === self) {
            // Down: the next style asks again.
            up = false;
            holder = null;
          }
        });
      }
      if (mine()) {
        send(next);
      }
    },
    dried: () => {
      if (mine()) {
        void say({ kind: "dried" });
      }
    },
    hide: () => {
      if (mine()) {
        void say({ kind: "hide" });
      }
    },
    release: () => {
      if (mine()) {
        void say({ kind: "release" });
      }
      up = false;
      style = null;
      taken = false;
      sent += 1;
      sending = false;
      if (holder === self) {
        holder = null;
      }
      self.tell();
    },
  };
}
