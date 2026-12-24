/**
 * Audience notice displayed above the first message of a local companion chat
 * (story 2.4, story 1.5; C1-REQ-17, CV/AD-8).
 *
 * Kept in its own leaf module so `lazy.tsx` and docked hosts can read the
 * sentence without pulling `companion-chat.tsx` or `@ag-ui/core` into their chunk.
 */
export const DEFAULT_CHAT_AUDIENCE =
  "Private on this device — only you and T3 Code read this conversation.";
