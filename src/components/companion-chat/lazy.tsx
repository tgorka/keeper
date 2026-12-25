/**
 * Lazy-loaded chunk boundary for {@link CompanionChat} (story 2.4).
 *
 * Story 1.5 docks this into the `aside` of `src/components/workspace/file-workspace.tsx`
 * so `@ag-ui/core` and the chat view stay out of the river map's initial chunk budget.
 */
import { lazy } from "react";

export {
  NOT_KEPT_CHAT_AUDIENCE,
  resolveConversationAudience,
  UNKNOWN_CHAT_AUDIENCE,
} from "./audience";
export type {
  CompanionChatHandle,
  CompanionChatProps,
  DraftHandover,
} from "./companion-chat";
export type { ChatSubject } from "./subject";

export const LazyCompanionChat = lazy(() =>
  import("./companion-chat").then((mod) => ({ default: mod.CompanionChat })),
);
