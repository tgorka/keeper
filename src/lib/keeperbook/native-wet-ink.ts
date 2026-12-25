/**
 * The page's half of the native wet layer (KB/AD-7, KB/AD-16): {@link NativeWetInk} over the
 * `wet_ink` command. Only keeper on Android has the layer; everywhere else, and where the device's
 * front buffer fails, {@link nativeWetInk} answers `null` and the page draws the wet stroke.
 */
import { logFailure } from "@/lib/failure";
import { wetInk } from "@/lib/ipc/client";
import type { WetInkStepVm } from "@/lib/ipc/gen/WetInkStepVm";
import type { NativeWetInk, WetInkStyle } from "./wet-ink";

/** Words to the layer go out one after another: the shell runs two at once in either order. */
let line: Promise<unknown> = Promise.resolve();

/** The page the one layer belongs to. A page that opened later has taken it from the one before. */
let holder: object | null = null;

function say(step: WetInkStepVm): Promise<boolean> {
  const answer = line.then(() => wetInk(step));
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
  const self = {};
  holder = self;
  const on = await say({ kind: "start" });
  if (!on || holder !== self) {
    return null;
  }
  /** Asked for: words go to the layer. */
  let up = true;
  /** The layer itself said that it is up. Only `start` tells: the layer takes a look also while it is down. */
  let confirmed = true;
  /** The last look sent, and whether the layer has it. */
  let look = 0;
  let lookTaken = false;
  const mine = () => up && holder === self;

  const start = (): void => {
    up = true;
    holder = self;
    confirmed = false;
    void say({ kind: "start" }).then((answer) => {
      if (!mine()) {
        return;
      }
      confirmed = answer;
      if (!answer) {
        // Down: the next style asks again.
        up = false;
        holder = null;
      }
    });
  };

  return {
    get drawing() {
      return mine() && confirmed && lookTaken;
    },
    setStyle: (style) => {
      // A page that was hidden let the layer go and takes it again, unless another page has it.
      if (!up && holder === null) {
        start();
      }
      if (!mine()) {
        return;
      }
      look += 1;
      const sent = look;
      lookTaken = false;
      void say(lookOf(style)).then((answer) => {
        if (sent === look) {
          lookTaken = answer;
        }
      });
    },
    dried: () => {
      if (mine()) {
        void say({ kind: "dried" });
      }
    },
    release: () => {
      if (mine()) {
        void say({ kind: "release" });
      }
      up = false;
      confirmed = false;
      lookTaken = false;
      if (holder === self) {
        holder = null;
      }
    },
  };
}
