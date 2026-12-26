/** What stands in the slot while T3's client does not: one plain sentence and one thing to do. */
import type { CompanionState } from "@/lib/stores/companion";
import type { CompanionInsideStore } from "@/lib/stores/companion-inside";

export type SlotAct = "settings" | "check" | "back" | "here" | "full";

export interface SlotSays {
  title: string;
  /** What keeper or the companion says of it, beside what to do. */
  why: string | null;
  act: { id: SlotAct; label: string } | null;
  /** Something goes on; there is nothing to do yet. */
  waits?: boolean;
}

const SETTINGS = { id: "settings", label: "Open Companion settings" } as const;
const CHECK = { id: "check", label: "Try again" } as const;

/** The stone became too small for T3's client: never a page for a phone, and never a place it was not sent to. */
export const TOO_SMALL: SlotSays = {
  title: "There is no room for the conversation here",
  why: "It goes on, and nothing you wrote is lost.",
  act: { id: "full", label: "Full screen" },
};

/** Why there is no conversation to show, by the companion's own word; `null` while it is well. */
function unwell({ on, status }: Pick<CompanionState, "on" | "status">): SlotSays | null {
  if (on === false || status?.reason === "off") {
    return {
      title: "Companion is switched off",
      why: "Switch it on in Settings to open your conversations.",
      act: SETTINGS,
    };
  }
  if (status === null || status.connected) return null;
  switch (status.reason) {
    case "not_running":
      return {
        title: "T3 Code isn’t running",
        why: "Start the T3 Code server on this device, then try again.",
        act: CHECK,
      };
    case "revoked":
      return {
        title: "Your access was taken back",
        why: "Connect keeper to T3 Code again to open your conversations.",
        act: SETTINGS,
      };
    case "not_connected":
    case null:
      return {
        title: "Companion isn’t connected",
        why: "Connect to T3 Code on this device to open your conversations.",
        act: SETTINGS,
      };
    default:
      return { title: "Companion isn’t available", why: status.sentence, act: CHECK };
  }
}

/** `null` while the client itself is to be shown. */
export function slotSays(
  inside: Pick<CompanionInsideStore, "vm" | "opening" | "refusal" | "window">,
  companion: Pick<CompanionState, "on" | "status">,
): SlotSays | null {
  const { vm, opening, refusal, window } = inside;
  // T3's page says itself when its server stops, and what was typed there stays in sight. What was
  // refused meanwhile, the sidebar says.
  if (vm.state === "ready" && vm.place === "inside") return null;
  const ill = unwell(companion);
  if (ill !== null) return ill;
  if (refusal !== null) {
    return {
      title: "The conversation did not open",
      why: refusal,
      act: { id: "back", label: "Try again" },
    };
  }
  if (vm.place === "window" && vm.state !== "none" && opening === null) {
    return {
      title: "This conversation is in its own window",
      why: null,
      act: { id: "here", label: "Bring it here" },
    };
  }
  if (opening !== null || vm.state === "starting") {
    return { title: "Opening T3 Code…", why: null, act: null, waits: true };
  }
  if (vm.state === "failed") {
    return {
      title: "The conversation stopped",
      why: "T3 Code’s page ended here. Your agents go on without it.",
      act: { id: "back", label: "Bring it back" },
    };
  }
  return window
    ? {
        title: "Conversations open in their own window",
        why: "You chose the separate window: what you choose on the left opens there.",
        act: { id: "here", label: "Bring it here" },
      }
    : {
        title: "No conversation is open",
        why: "Choose one on the left, or start a new one.",
        act: { id: "here", label: "Open T3 Code" },
      };
}
