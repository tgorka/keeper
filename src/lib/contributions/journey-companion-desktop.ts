/**
 * Desktop-only companion Ask and "Conversations about this" registration for River
 * (story 3.4).
 *
 * Kept behind its own build-excluded composition boundary (`scripts/vite-mobile-companion-trim.ts`)
 * so mobile builds omit desktop subscriptions, formatter imports, and About-section wiring, and so
 * importing `journey-shell.tsx` on mobile or detached shells attaches zero listeners or store
 * subscriptions.
 */
import type { JourneyConversationShell } from "@/components/graph-journey/shell-port";
import { linuxChords } from "@/lib/chord";
import type { CompanionReason } from "@/lib/ipc/gen/CompanionReason";
import { companionElsewhere } from "@/lib/places/companion-elsewhere";
import { accountStore } from "@/lib/stores/account";
import { accountsStore } from "@/lib/stores/accounts";
import {
  type CompanionState,
  companionLocalEnvironment,
  companionStore,
} from "@/lib/stores/companion";
import {
  afterKeysReleased,
  discardPendingCompanionDraft,
  openCompanion,
} from "@/lib/stores/companion-inside";
import { shellRegistryStore } from "@/lib/stores/shell-registry";

/**
 * What a row and the main act of the Conversations place do (CO/AD-10, D-120): the companion here, in
 * keeper's own window, or in its separate one, as the person chose last. A detached window has only the
 * separate one (`window_gate.rs`). The place's feed takes it from here, so no feed holds a shell command
 * of its own.
 */
export const companionShell = { open: openCompanion };

/** Companion status reasons that make starting or talking to T3 unavailable (history issues do not). */
const UNUSABLE_COMPANION_REASONS = new Set<CompanionReason>([
  "unavailable",
  "off",
  "no_cli",
  "not_running",
  "not_yours",
  "wrong_version",
  "not_connected",
  "revoked",
]);

function isCompanionUsable({ on, status }: Pick<CompanionState, "on" | "status">): boolean {
  if (on === false || status === null) return false;
  if (!status.enabled || !status.connected || !status.available) return false;
  return status.reason === null || !UNUSABLE_COMPANION_REASONS.has(status.reason);
}

type SubjectModuleLoader = () => Promise<typeof import("@/components/companion-chat/subject")>;
const defaultSubjectLoader: SubjectModuleLoader = () =>
  import("@/components/companion-chat/subject");
let loadSubjectModule: SubjectModuleLoader = defaultSubjectLoader;

/** Test-only hook to delay or intercept the lazy subject formatter import (story 3.4). */
export function setSubjectLoaderForTest(loader: SubjectModuleLoader | null): void {
  loadSubjectModule = loader ?? defaultSubjectLoader;
}

let desktopAuthorityGen = 0;
let lastCompanionAuthoritySig = "";
const desktopAuthorityListeners = new Set<() => void>();
let authorityWatcherRefs = 0;
let detachAuthorityWatchers: (() => void) | null = null;

function companionAuthoritySig(state: CompanionState): string {
  return JSON.stringify([
    state.on,
    state.status?.enabled ?? null,
    state.status?.connected ?? null,
    state.status?.available ?? null,
    state.status?.reason ?? null,
    state.told,
    companionLocalEnvironment() ?? "",
  ]);
}

function bumpDesktopAuthority(): void {
  desktopAuthorityGen += 1;
  for (const listener of desktopAuthorityListeners) listener();
}

/**
 * Attach authority subscriptions lazily ONLY while at least one desktop River subscriber or
 * in-flight Ask attempt needs them, so mobile and detached shells install zero listeners.
 */
function retainDesktopAuthority(): () => void {
  authorityWatcherRefs += 1;
  if (authorityWatcherRefs === 1 && detachAuthorityWatchers === null) {
    lastCompanionAuthoritySig = companionAuthoritySig(companionStore.getState());
    const offCompanion = companionStore.subscribe((state) => {
      const sig = companionAuthoritySig(state);
      if (sig !== lastCompanionAuthoritySig) {
        lastCompanionAuthoritySig = sig;
        bumpDesktopAuthority();
      }
    });
    const offAccounts = accountsStore.subscribe((now, before) => {
      if (now.accounts !== before.accounts) bumpDesktopAuthority();
    });
    const offAccount = accountStore.subscribe((now, before) => {
      if (now.vm !== before.vm) bumpDesktopAuthority();
    });
    const offRegistry = shellRegistryStore.subscribe((now, before) => {
      if (now.registry !== before.registry) bumpDesktopAuthority();
    });
    const hasWindow = typeof window !== "undefined";
    if (hasWindow) window.addEventListener("keeper:drives-changed", bumpDesktopAuthority);
    detachAuthorityWatchers = () => {
      offCompanion();
      offAccounts();
      offAccount();
      offRegistry();
      if (hasWindow) window.removeEventListener("keeper:drives-changed", bumpDesktopAuthority);
      detachAuthorityWatchers = null;
    };
  }
  let released = false;
  return () => {
    if (released) return;
    released = true;
    authorityWatcherRefs = Math.max(0, authorityWatcherRefs - 1);
    if (authorityWatcherRefs === 0) detachAuthorityWatchers?.();
  };
}

/** Detached window saved-file conversation port (omits main-window Ask and About-section wiring). */
export const detachedConversation: JourneyConversationShell = {
  localEnvironment: companionLocalEnvironment,
  canChat: () => isCompanionUsable(companionStore.getState()),
  openInT3: ({ threadId, environmentId }) => openCompanion({ threadId, environmentId }),
  elsewhere: companionElsewhere,
  chat: async () => (await import("@/components/companion-chat/companion-chat")).CompanionChat,
};

/** Desktop main-window conversation port: saved conversations, About section, and Ask about this. */
export const desktopConversation: JourneyConversationShell = {
  ...detachedConversation,
  subscribeAvailability: (listener) => {
    const release = retainDesktopAuthority();
    desktopAuthorityListeners.add(listener);
    return () => {
      desktopAuthorityListeners.delete(listener);
      release();
    };
  },
  linuxShortcuts: () => linuxChords(),
  afterKeysReleased,
  discardPendingDraft: discardPendingCompanionDraft,
  ask: async (subject, options) => {
    const releaseAuthority = retainDesktopAuthority();
    const startGen = desktopAuthorityGen;
    let abandoned = options?.signal?.aborted === true;
    let disposed = false;
    const dispose = () => {
      if (disposed) return;
      disposed = true;
      if (typeof window !== "undefined") window.removeEventListener("blur", onBlur);
      if (typeof document !== "undefined") document.removeEventListener("visibilitychange", onVis);
      options?.signal?.removeEventListener("abort", onAbort);
      releaseAuthority();
    };
    const abandon = () => {
      abandoned = true;
      dispose();
      options?.onAbandoned?.();
    };
    const onBlur = () => abandon();
    const onVis = () => {
      if (document.visibilityState !== "visible") abandon();
    };
    const onAbort = () => abandon();
    if (abandoned) {
      dispose();
      options?.onAbandoned?.();
      return false;
    }
    if (typeof window !== "undefined") window.addEventListener("blur", onBlur);
    if (typeof document !== "undefined") document.addEventListener("visibilitychange", onVis);
    options?.signal?.addEventListener("abort", onAbort, { once: true });
    const stillCurrent = () => {
      const callerOk = options?.isCurrent?.() !== false;
      const ok =
        !abandoned &&
        options?.signal?.aborted !== true &&
        callerOk &&
        desktopAuthorityGen === startGen &&
        isCompanionUsable(companionStore.getState()) &&
        (typeof document === "undefined" ||
          (document.visibilityState === "visible" && document.hasFocus()));
      if (!ok) abandon();
      return ok;
    };
    try {
      if (!stillCurrent()) return false;
      const { formatAboutSubject } = await loadSubjectModule();
      if (!stillCurrent()) return false;
      const prompt = formatAboutSubject(subject);
      if (prompt === null) return false;
      const opening = openCompanion(
        { prompt },
        {
          enters: false,
          oneShotDraft: true,
          actionId: options?.actionId,
          isCurrent: stillCurrent,
        },
      );
      if (!abandoned) options?.onDispatched?.();
      dispose();
      return await opening;
    } finally {
      dispose();
    }
  },
  openAboutRow: ({ environmentId, threadId }, options) =>
    openCompanion(
      { threadId, environmentId },
      {
        enters: false,
        aboutRow: true,
        actionId: options?.actionId,
        isCurrent: options?.isCurrent,
      },
    ),
  aboutSection: async () =>
    (await import("@/components/agents-inside/node-conversations")).NodeConversations,
};
