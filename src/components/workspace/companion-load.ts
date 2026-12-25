/**
 * What a docked conversation needs to know of the person's T3 Code on this device: whether it is
 * there, which conversations it has, and which one opens. Read by the file workspace (story 1.5) and
 * by the conversation on the river map.
 */
import { coreClient, isCoreError } from "@/lib/core";
import type { PinnedConversationVm } from "@/lib/ipc/client";
import type { CompanionSettingsVm } from "@/lib/ipc/gen/CompanionSettingsVm";
import type { CompanionStatusVm } from "@/lib/ipc/gen/CompanionStatusVm";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import type { ThreadsPageVm } from "@/lib/ipc/gen/ThreadsPageVm";
import { primaryViewStore } from "@/lib/stores/primary-view";
import { settingsUiStore } from "@/lib/stores/settings-ui";
import {
  resolveInitialConversation,
  type WithOptionalEnvironmentId,
} from "./file-conversation-storage";

export type CompanionLoadState =
  | { kind: "checking" }
  | { kind: "unavailable"; reason: CompanionStatusVm["reason"] | null; sentence: string }
  | {
      kind: "ready";
      status: WithOptionalEnvironmentId<CompanionStatusVm>;
      settings: CompanionSettingsVm | null;
      threadsPage: WithOptionalEnvironmentId<ThreadsPageVm> | null;
      threads: ThreadRowVm[];
      pinned: PinnedConversationVm | null;
    };

export type ReadPinned = () => PinnedConversationVm | null | Promise<PinnedConversationVm | null>;

/** Reads T3 Code's state, and which conversation opens where `lastThreadId` was talked in last. */
export async function loadCompanion(
  lastThreadId: () => string | null,
  readPinned: ReadPinned,
): Promise<{ state: CompanionLoadState; threadId: string | null }> {
  try {
    const status = (await coreClient().call(
      "companion.status",
      {},
    )) as WithOptionalEnvironmentId<CompanionStatusVm>;
    if (!status.enabled || !status.connected) {
      const { reason, sentence } = status;
      return { state: { kind: "unavailable", reason, sentence }, threadId: null };
    }
    const [threadsRes, pinnedRes, settingsRes] = await Promise.allSettled([
      coreClient().call("companion.threads", { shelf: "active", limit: 30 }),
      readPinned(),
      coreClient().call("companion.settings", {}),
    ]);
    const threadsPage =
      threadsRes.status === "fulfilled"
        ? (threadsRes.value as WithOptionalEnvironmentId<ThreadsPageVm>)
        : null;
    const threads = threadsPage?.rows ?? [];
    const pinned = pinnedRes.status === "fulfilled" ? pinnedRes.value : null;
    const settings =
      settingsRes.status === "fulfilled" ? (settingsRes.value as CompanionSettingsVm) : null;
    const resolved = resolveInitialConversation({
      lastThreadId: lastThreadId(),
      pinned,
      threadsPage,
      status,
      localThreads: threads,
    });
    return {
      state: { kind: "ready", status, settings, threadsPage, threads, pinned },
      threadId: resolved.kind === "thread" ? resolved.threadId : null,
    };
  } catch (raw: unknown) {
    const known = isCoreError(raw) && raw.code !== "NOT_FOUND";
    return {
      state: {
        kind: "unavailable",
        reason: known ? (raw.reason as CompanionStatusVm["reason"]) : null,
        sentence: known ? raw.message : "",
      },
      threadId: null,
    };
  }
}

/** Why there is nobody to talk to here, in one sentence, and whether Settings can change that. */
export function quietNoCompanionMessage(
  reason: CompanionStatusVm["reason"] | null,
  sentence: string,
): { text: string; showSettings: boolean } {
  if (reason === "unavailable") {
    return {
      text: sentence || "T3 Code companion is not available in this build of keeper.",
      showSettings: false,
    };
  }
  if (reason === "off" || reason === "no_cli" || reason === "not_connected" || reason === null) {
    return {
      text: "No companion connected on this device — install T3 Code and turn it on in Settings › Companion to talk beside files.",
      showSettings: true,
    };
  }
  return {
    text: `${sentence || "Companion is not connected on this device."} Open Settings › Companion to connect.`,
    showSettings: true,
  };
}

export function openCompanionSettings(): void {
  settingsUiStore.getState().revealSection("companion");
  primaryViewStore.getState().setView("settings");
}
