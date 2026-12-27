/**
 * Minimal static gate and shared single-flight token for "Ask about this…" (story 3.4, A3-REQ-05).
 */
import { useCallback, useSyncExternalStore } from "react";
import type { JourneyConversationShell } from "./shell-port";

export const ASK_ABOUT = "Ask about this…";
export const ASK_ABOUT_FILE = "Ask about this file";
export const ABOUT_SECTION_TITLE = "Conversations about this";
export const ASK_HANDOFF_NAME = "Ask about this";
export const ASKS_WITHIN_MS = 60_000;

export const canAskAbout = (conversation: JourneyConversationShell | undefined): boolean =>
  conversation?.ask !== undefined && conversation.canChat();

const NO_SUB = () => {};

export function useCanAskAbout(conversation: JourneyConversationShell | undefined): boolean {
  const subscribe = useCallback(
    (listener: () => void) => conversation?.subscribeAvailability?.(listener) ?? NO_SUB,
    [conversation],
  );
  return useSyncExternalStore(
    subscribe,
    () => canAskAbout(conversation),
    () => false,
  );
}

export const askAboutHint = ({
  domain,
  merged = false,
  linux = false,
}: {
  domain?: string;
  merged?: boolean;
  linux?: boolean;
} = {}): string =>
  `Begins a new conversation about this${merged && domain ? ` (${domain})` : ""}. Only the name and link go into the draft. Nothing is sent.${linux ? " · Alt+A" : ""}`;

let activeToken: symbol | null = null;
let nextActionId = 0;

export function nextAskActionId(): number {
  nextActionId += 1;
  return nextActionId;
}

export const isAskingAbout = (): boolean => activeToken !== null;
export const ownsAskToken = (token: symbol): boolean => activeToken === token;
export function claimAskToken(): symbol | null {
  if (activeToken !== null) return null;
  activeToken = Symbol("askAbout");
  return activeToken;
}
export function releaseAskToken(token: symbol): void {
  if (activeToken === token) activeToken = null;
}
export function resetAskAboutForTest(): void {
  activeToken = null;
  nextActionId = 0;
}
