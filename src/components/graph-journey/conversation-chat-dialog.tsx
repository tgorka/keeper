/**
 * Keeper's own chat view opened from a saved conversation's node on the map (story 2.6, CV/AD-3,
 * C2-REQ-17): loads `CompanionChat` lazily through `shell.conversation.chat()`, with the focus and
 * Escape rules of its sibling dialogs.
 */
import { Loader2, MessageSquare, X } from "lucide-react";
import { type ComponentType, useEffect, useId, useRef, useState } from "react";
import { logFailure } from "@/lib/failure";
import { sentenceOf } from "./core-sentence";
import type { JourneyActionDialogProps, JourneyActionRequest } from "./journey-action-dialog";
import type { ConversationChatProps, JourneyConversationShell } from "./shell-port";
import "./promote-dialog.css";

const logChat = logFailure("journey.conversationChat");

/** Mounted by the map in place of its other dialogs, for a request of this kind alone. */
export function ConversationChatDialog({
  request,
  conversation,
  onClose,
}: JourneyActionDialogProps) {
  if (request?.kind !== "chat" || conversation?.chat === undefined) return null;
  return (
    <Opened
      request={request}
      conversation={conversation}
      loadChat={conversation.chat}
      onClose={onClose}
    />
  );
}

function Opened({
  request,
  conversation,
  loadChat,
  onClose,
}: {
  request: Extract<JourneyActionRequest, { kind: "chat" }>;
  conversation: JourneyConversationShell;
  loadChat: () => Promise<ComponentType<ConversationChatProps>>;
  onClose(): void;
}) {
  const id = useId();
  const closeRef = useRef<HTMLButtonElement>(null);
  const [Chat, setChat] = useState<ComponentType<ConversationChatProps> | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    const before = document.activeElement;
    closeRef.current?.focus();
    return () => {
      if (before instanceof HTMLElement && before.isConnected) {
        requestAnimationFrame(() => before.focus());
      }
    };
  }, []);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.preventDefault();
      event.stopPropagation();
      onClose();
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [onClose]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: `attempt` retries loading the lazy chunk.
  useEffect(() => {
    let live = true;
    setError(null);
    void loadChat().then(
      (loaded) => {
        if (live) setChat(() => loaded);
      },
      (raw: unknown) => {
        logChat(raw);
        if (live) setError(sentenceOf(raw, "keeper could not open the conversation view."));
      },
    );
    return () => {
      live = false;
    };
  }, [loadChat, attempt]);

  return (
    <div className="journey-action-backdrop">
      <div
        role="dialog"
        aria-modal="true"
        aria-labelledby={`${id}-title`}
        className="journey-action-dialog journey-chat-dialog"
        data-testid="journey-conversation-chat-dialog"
        onKeyDown={(event) => event.stopPropagation()}
      >
        <header className="journey-action-head">
          <h2 id={`${id}-title`} className="journey-action-title">
            <MessageSquare className="size-4 shrink-0" aria-hidden />
            <span>{request.title}</span>
          </h2>
          <button
            ref={closeRef}
            type="button"
            className="journey-action-close"
            aria-label="Close"
            onClick={onClose}
          >
            <X className="size-4" aria-hidden />
          </button>
        </header>
        <div className="journey-action-body journey-chat-body">
          {Chat !== null ? (
            <Chat
              threadId={request.threadId}
              title={request.title}
              className="h-full border-0"
              onOpenInCompanion={(threadId) =>
                void conversation
                  .openInT3({ threadId, environmentId: request.environmentId })
                  .catch(logChat)
              }
            />
          ) : error !== null ? (
            <div className="space-y-2 p-4">
              <p className="journey-action-error" role="alert">
                {error}
              </p>
              <button
                type="button"
                className="journey-action-btn"
                onClick={() => setAttempt((n) => n + 1)}
              >
                Try again
              </button>
            </div>
          ) : (
            <p className="journey-action-hint p-4" role="status">
              <Loader2 className="size-3.5 journey-spin" aria-hidden />
              Opening conversation…
            </p>
          )}
        </div>
      </div>
    </div>
  );
}
