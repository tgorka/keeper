/**
 * What Settings › Companion says (companion E01 S6). What is the matter is keeper's own sentence
 * (`CompanionStatusVm.sentence`); the next step, and what a person reads before a yes, are here.
 */
import type { CompanionReason } from "@/lib/ipc/gen/CompanionReason";
import type { ThreadProjectVm } from "@/lib/ipc/gen/ThreadProjectVm";

export { driveName, readerNames } from "@/lib/drive-words";

export const COMPANION_TITLE = "Companion";
/** Before the first connection: whose program it is, and what keeper will be able to do there. */
export const COMPANION_NOTE =
  "Companion is T3 Code: a separate program that runs your coding agents, and no part of keeper. Once you connect it, keeper can read its conversations on this computer and organise them: settle, archive, pin or snooze. keeper starts no agent there and sends no message.";
export const COMPANION_SWITCH = "Use the companion on this computer";
export const COMPANION_TELL = "Tell me when an agent needs me";
export const COMPANION_TELL_NOTE =
  "A notice on this computer says which conversation waits, never what is asked. You answer in the conversation. Do Not Disturb keeps it quiet.";
export const COMPANION_TELL_FAILED = "That setting was not changed.";
export const COMPANION_MACHINES = "Show conversations of my other machines";
/** What the person says yes to: what is read, of whom, and how it is taken back. */
export const COMPANION_MACHINES_NOTE =
  "keeper then asks T3 Code on this computer for the active conversations of the machines you linked there: titles, projects and what they wait for, never what is written in them. It asks no other machine itself and changes nothing there. T3 Code lists this access as “keeper list”; switching this off gives it back. A link in use does not run out.";
export const COMPANION_OFF =
  "While this is off, keeper reads nothing of T3 Code and shows nothing of it.";
export const COMPANION_LOOKING = "Looking for T3 Code on this computer.";
export const COMPANION_CONNECT = "Connect";
export const COMPANION_CONNECT_AGAIN = "Connect again";
export const COMPANION_DISCONNECT = "Disconnect";
export const COMPANION_DISCONNECT_NOTE =
  "Disconnecting gives keeper's access back and signs the companion window out. Saved files stay where they are.";
export const COMPANION_CHECK = "Check again";
export const COMPANION_READ_FAILED = "keeper could not read how the companion stands.";

/** The one thing to do about a reason, after keeper's sentence; `null` where a button says it. */
export const COMPANION_STEP: Record<CompanionReason, string | null> = {
  unavailable: null,
  off: null,
  // Where the command is named is in keeper's sentence.
  no_cli: "If T3 Code is not installed here yet, install it. Then check again.",
  not_running: "Start T3 Code, then check again.",
  not_yours: "Start T3 Code as yourself, then check again.",
  wrong_version: "When that is done, check again.",
  not_connected: null,
  revoked: null,
  // What is saved, and what stops it, is said with each choice.
  no_consent: null,
  readers_changed: null,
  zone_not_kept: null,
  disk: null,
};

export const KEEP_TITLE = "Saved conversations";
export const KEEP_NOTE =
  "keeper can save conversations as files in one of your drives, each in its project's session folder.";
/** What was chosen stands while keeper is not connected, and nothing comes of it. */
export const KEEP_NOT_CONNECTED =
  "keeper is not connected, so nothing is saved now. What you chose applies again once you connect.";
export const KEEP_NONE = "You have not chosen any, so nothing is saved.";
export const KEEP_CHOOSE = "Choose what is saved";
export const KEEP_ADD = "Save another project";
/** Every project is saved in one drive: the next choice is for one of them. */
export const KEEP_ELSEWHERE = "Save one project elsewhere";
export const KEEP_OF = "Conversations of";
export const KEEP_ALL = "All projects";
export const KEEP_DRIVE = "Save them in";
export const KEEP_NO_DRIVE = "No drive is on this device. Connect one under Sync & drives first.";
export const KEEP_READERS_UNKNOWN =
  "keeper does not know who can read it, so it cannot be chosen now.";
export const KEEP_ZONE_LATER =
  "This device does not keep its sessions folder yet, and saves nothing there until it does.";
/** Under the readers, before the yes. */
export const KEEP_IS_A_FILE =
  "A saved conversation is an ordinary file there: they, and every agent of theirs, can read it. Only conversations that begin after you say yes are saved.";
export const KEEP_CANCEL = "Cancel";
/** What was on screen is no longer so: the person chooses again. */
export const KEEP_READERS_MOVED = "Who can read that drive changed just now. Choose a drive again.";
export const KEEP_PROJECT_GONE = "That project is not in T3 Code any more. Choose again.";

/** The project by its title, and by its folder where that says more. */
export function projectName({ title, folder }: ThreadProjectVm): string {
  const name = title.trim() || folder || "Untitled project";
  return folder === null || folder === name ? name : `${name} (${folder})`;
}

interface Stopped {
  why: string;
  step: string;
}

/** The drive of a choice is not on this device, whatever stopped it. */
export const DRIVE_GONE: Stopped = {
  why: "The drive it was saved in is not on this device, so nothing is saved.",
  step: "Change where it is saved, or stop saving it.",
};

/** Right after keeper starts it has not opened its drives yet: nothing stopped. */
export const DRIVE_OPENING =
  "keeper cannot open its drive now. What ends meanwhile is saved once it can.";

/** Saving stopped, and no choice says why: what was chosen could not be read. */
export const KEEP_STOPPED_STEP = "Make room on the disk, then open Settings again.";

/** Why nothing is saved for a choice now, and the step that puts it right. */
export function stoppedWords(reason: CompanionReason, drive: string): Stopped | null {
  switch (reason) {
    case "readers_changed":
      return {
        why: `Who can read ${drive} changed since you chose it, so nothing is saved there now.`,
        step: "Look at who can read it, and choose again.",
      };
    case "zone_not_kept":
      return {
        why: `This device does not keep the sessions folder of ${drive}, so nothing is saved there now.`,
        step: `Open Files, and pin the sessions folder of ${drive}.`,
      };
    case "disk":
      return {
        why: `keeper could not write to ${drive}, so a conversation was not saved.`,
        step: "Make room on the disk, or let keeper write to the drive's folder. keeper then tries again.",
      };
    default:
      return null;
  }
}
