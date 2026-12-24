/**
 * Audience sentence displayed above the first message of a companion chat
 * (story 2.4, story 1.5; C1-REQ-17, CV/AD-8).
 *
 * Truthfulness rules:
 * - Never defaults to claiming privacy: while keeper does not know whether the
 *   conversation is kept or who reads its drive, it says it does not know yet.
 * - When kept in a drive whose readers are known, names the drive and readers
 *   just as Settings › Companion's consent dialog does (`driveName`, `readerNames`).
 * - When confirmed not kept, says it stays on this device with T3 Code and the
 *   model provider T3 sends it to.
 */
import { driveName, readerNames } from "@/lib/drive-words";
import type { CompanionDriveVm } from "@/lib/ipc/gen/CompanionDriveVm";
import type { CompanionSettingsVm } from "@/lib/ipc/gen/CompanionSettingsVm";

export const UNKNOWN_CHAT_AUDIENCE = "Keeper does not know yet who can read this conversation.";

export const NOT_KEPT_CHAT_AUDIENCE =
  "Private to this device, T3 Code, and the model provider it sends to.";

function driveSegmentFromSavedLink(savedLink: string): string | null {
  const match = /^keeper:\/\/d\/([^/]+)/.exec(savedLink.trim());
  return match?.[1] ? decodeURIComponent(match[1]) : null;
}

function formatKeptDriveAudience(drive: CompanionDriveVm | undefined): string {
  if (drive === undefined) {
    return UNKNOWN_CHAT_AUDIENCE;
  }
  if (drive.readers === null || drive.readers.length === 0) {
    return `Kept in ${driveName(drive)} — keeper does not know yet who can read it.`;
  }
  return `Kept in ${driveName(drive)}: read by ${readerNames(drive.readers)}.`;
}

export interface ConversationAudienceInput {
  settings: CompanionSettingsVm | null;
  /** Project id of the conversation when known (used to match project-scoped keeping choices). */
  projectId?: string | null;
  /** `keeper://` link if the conversation already has a saved file in a drive. */
  savedLink?: string | null;
}

/** Derive who can read this conversation from keeper's keeping settings and drive readers. */
export function resolveConversationAudience(input: ConversationAudienceInput): string {
  const { settings } = input;
  if (settings === null || !Array.isArray(settings.choices) || !Array.isArray(settings.drives)) {
    return UNKNOWN_CHAT_AUDIENCE;
  }

  const projectId = input.projectId?.trim() || null;
  const savedLink = input.savedLink?.trim() || null;
  const hasProjectScopedChoice = settings.choices.some((choice) => choice.scope === "project");

  // If project-scoped keeping choices exist and we don't know this conversation's project,
  // we cannot safely tell whether it is kept or not — never claim privacy.
  if (projectId === null && hasProjectScopedChoice) {
    return UNKNOWN_CHAT_AUDIENCE;
  }

  const covering =
    (projectId !== null
      ? settings.choices.find(
          (choice) => choice.scope === "project" && choice.projectId === projectId,
        )
      : undefined) ??
    settings.choices.find((choice) => choice.scope === "all") ??
    null;

  if (covering !== null) {
    const drive = settings.drives.find((one) => one.id === covering.drive);
    if (drive === undefined && settings.status.history === "starting") {
      return UNKNOWN_CHAT_AUDIENCE;
    }
    const stoppedReason =
      covering.stopped ?? (drive?.sessionsKept === false ? "zone_not_kept" : null);
    if (stoppedReason === null) {
      return formatKeptDriveAudience(drive);
    }
  }

  if (savedLink !== null) {
    const seg = driveSegmentFromSavedLink(savedLink);
    const matchedDrive =
      (covering !== null ? settings.drives.find((one) => one.id === covering.drive) : undefined) ??
      (seg !== null
        ? settings.drives.find((one) => one.id === seg || one.domain === seg || one.name === seg)
        : undefined);
    if (matchedDrive !== undefined) {
      return formatKeptDriveAudience(matchedDrive);
    }
    return "Kept in a drive — keeper does not know yet who can read it.";
  }

  return NOT_KEPT_CHAT_AUDIENCE;
}
