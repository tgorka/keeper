/**
 * Standalone passage-comments side panel (epic-open-and-read, story 1.4, CV/AD-9; C1-REQ-13..15).
 *
 * Intentionally holds zero IPC/shell imports: one callback (`onPutInChat`) receives the finished
 * draft text (at most 8,000 characters), so story 1.4 hands it to `companion_open` and story 1.5
 * can feed the exact same component into the docked chat composer.
 */
import { MessageSquarePlus, Send, Trash2, X } from "lucide-react";
import {
  type FormEvent,
  type KeyboardEvent,
  useEffect,
  useId,
  useMemo,
  useRef,
  useState,
} from "react";
import { useUnkeptFile } from "@/lib/close-edits";
import { KEPT } from "@/lib/field-marks";
import { HeldWords } from "@/lib/kept-texts";
import type {
  PassageComment,
  PassageSelection,
  PutCommentsInChat,
} from "@/lib/viewers/comment-types";
import { COMMENT_DRAFT_MAX_CHARS, formatCommentsDraft } from "./format-draft";
import { formatAnchor } from "./selection";

export interface CommentsPanelProps {
  /** The open file's `keeper://` link. */
  fileLink: string;
  /** Display name of the file. */
  fileName: string;
  /** Current selection in the file, or `null` when nothing is selected. */
  selection: PassageSelection | null;
  /** Whether the new-comment composer is open. */
  composing: boolean;
  /** Open or close the new-comment composer. */
  onComposingChange(open: boolean): void;
  /** Collected comments waiting beside the file. */
  comments: readonly PassageComment[];
  /** Add a new comment to the list (never modifies the file). */
  onAddComment(comment: PassageComment): void;
  /** Remove one collected comment by id. */
  onRemoveComment(id: string): void;
  /** Clear all collected comments. */
  onClearComments(): void;
  /**
   * Takes the finished draft (<= 8,000 chars) and opens it as an unsent draft in the chat.
   * The comments it holds are removed ONLY when this resolves to `true`; what did not fit stays.
   */
  onPutInChat: PutCommentsInChat;
  /** Optional label for the submit button (defaults to "Put in the chat"; story 6.7 uses "Put in the room"). */
  submitLabel?: string;
  /** Close the comments panel. */
  onClose(): void;
}

function errorSentence(error: unknown): string {
  if (
    typeof error === "object" &&
    error !== null &&
    "message" in error &&
    typeof error.message === "string" &&
    error.message.trim() !== ""
  ) {
    return error.message;
  }
  if (error instanceof Error && error.message.trim() !== "") return error.message;
  return "keeper could not open the chat. Your comments are still here.";
}

let commentSeq = 0;

function nextCommentId(): string {
  commentSeq += 1;
  return `comment-${Date.now()}-${commentSeq}`;
}

export function CommentsPanel({
  fileLink,
  fileName,
  selection,
  composing,
  onComposingChange,
  comments,
  onAddComment,
  onRemoveComment,
  onClearComments,
  onPutInChat,
  submitLabel = "Put in the chat",
  onClose,
}: CommentsPanelProps) {
  const inputId = useId();
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const [note, setNote] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [statusMessage, setStatusMessage] = useState<string | null>(null);
  const [errorMessage, setErrorMessage] = useState<string | null>(null);
  // Hold the selection that opened the composer so moving focus into the textarea never drops it.
  const [draftSelection, setDraftSelection] = useState<PassageSelection | null>(selection);
  /** Owned recovery value for an unfinished passage-comment composer draft (survives stop/restart). */
  const heldDraftRef = useRef<HeldWords | null>(null);
  const draftVersionRef = useRef(0);
  const noteRef = useRef(note);
  noteRef.current = note;

  const draftKey = `comment-draft:${fileLink}`;
  useUnkeptFile(composing && note.trim() !== "", draftKey, "comments");

  // Loosen any unfinished composer draft when switching files or unmounting the comments panel.
  // biome-ignore lint/correctness/useExhaustiveDependencies: reset holder when the commented file changes.
  useEffect(() => {
    return () => {
      if (noteRef.current.trim() !== "") {
        heldDraftRef.current?.loosen();
      }
      heldDraftRef.current = null;
      draftVersionRef.current = 0;
    };
  }, [fileLink]);

  const settleDraft = () => {
    draftVersionRef.current += 1;
    heldDraftRef.current?.saved(draftVersionRef.current);
  };

  useEffect(() => {
    if (selection !== null) {
      setDraftSelection(selection);
    }
  }, [selection]);

  useEffect(() => {
    if (composing) {
      setErrorMessage(null);
      inputRef.current?.focus();
    }
  }, [composing]);

  const activeSelection = composing ? (selection ?? draftSelection) : selection;

  const formatted = useMemo(() => formatCommentsDraft(comments), [comments]);

  const updateNote = (next: string) => {
    noteRef.current = next;
    setNote(next);
    draftVersionRef.current += 1;
    if (next.trim() === "") {
      heldDraftRef.current?.saved(draftVersionRef.current);
      return;
    }
    heldDraftRef.current ??= new HeldWords(
      "comments:draft",
      fileLink,
      () => `Comment draft on ${fileName}`,
      fileLink,
      draftKey,
    );
    const rescued =
      activeSelection !== null
        ? `${formatAnchor(activeSelection.anchor)}: "${activeSelection.quote}"\n${next}`
        : next;
    heldDraftRef.current.rescue(rescued, draftVersionRef.current, true);
  };

  const submitComment = () => {
    const trimmed = note.trim();
    if (activeSelection === null || trimmed === "") return;
    onAddComment({
      id: nextCommentId(),
      fileLink,
      fileName,
      quote: activeSelection.quote,
      anchor: activeSelection.anchor,
      note: trimmed,
    });
    const nextCount = comments.length + 1;
    settleDraft();
    noteRef.current = "";
    setNote("");
    onComposingChange(false);
    setErrorMessage(null);
    setStatusMessage(
      `Comment added. ${nextCount} ${nextCount === 1 ? "comment" : "comments"} waiting.`,
    );
  };

  const onFormSubmit = (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    submitComment();
  };

  const onInputKeyDown = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if ((event.ctrlKey || event.metaKey) && event.key === "Enter") {
      event.preventDefault();
      event.stopPropagation();
      submitComment();
      return;
    }
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      settleDraft();
      noteRef.current = "";
      setNote("");
      onComposingChange(false);
    }
  };

  const onPutClick = async () => {
    if (comments.length === 0 || submitting) return;
    const handed = comments.slice(0, formatted.includedCount);
    const left = formatted.omittedCount;
    setSubmitting(true);
    setErrorMessage(null);
    setStatusMessage(null);
    try {
      const opened = await onPutInChat(formatted.text);
      if (opened) {
        // What did not fit, or came while the chat opened, waits here for the next draft.
        for (const item of handed) onRemoveComment(item.id);
        setStatusMessage(
          left === 0
            ? "Draft opened in chat. Nothing was sent."
            : `Draft opened in chat. Nothing was sent. ${left} ${left === 1 ? "comment" : "comments"} did not fit and still ${left === 1 ? "waits" : "wait"} here.`,
        );
      } else {
        setErrorMessage("The chat did not open. Your comments are still here.");
      }
    } catch (error: unknown) {
      setErrorMessage(errorSentence(error));
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <aside
      aria-label={`Comments on ${fileName}`}
      className="journey-comments-panel"
      data-testid="comments-panel"
    >
      <div className="journey-comments-head">
        <span className="journey-comments-title">
          <MessageSquarePlus className="size-3.5 shrink-0" aria-hidden />
          <span>Comments</span>
          {comments.length > 0 && (
            <span className="journey-comments-count">
              {comments.length}
              <span className="sr-only"> waiting</span>
            </span>
          )}
        </span>
        <button
          type="button"
          className="journey-comments-icon-btn"
          aria-label="Close comments"
          onClick={onClose}
        >
          <X className="size-3.5" aria-hidden />
        </button>
      </div>

      {statusMessage !== null && (
        <p className="journey-comments-status" role="status" aria-live="polite">
          {statusMessage}
        </p>
      )}
      {errorMessage !== null && (
        <p className="journey-comments-error" role="alert">
          {errorMessage}
        </p>
      )}

      {composing && (
        <form className="journey-comments-composer" onSubmit={onFormSubmit}>
          {activeSelection !== null ? (
            <>
              <div className="journey-comments-anchor-row">
                <span className="journey-comments-anchor">
                  {formatAnchor(activeSelection.anchor)}
                </span>
                <span className="journey-comments-quote-label">Quoted from file</span>
              </div>
              <blockquote className="journey-comments-quote">{activeSelection.quote}</blockquote>
              <label htmlFor={inputId} className="journey-comments-label">
                Your comment
              </label>
              <textarea
                {...KEPT}
                ref={inputRef}
                id={inputId}
                rows={3}
                className="journey-comments-input"
                placeholder="Write a comment on this passage…"
                value={note}
                onChange={(e) => updateNote(e.target.value)}
                onKeyDown={onInputKeyDown}
              />
              <div className="journey-comments-composer-actions">
                <button
                  type="submit"
                  className="journey-viewer-button"
                  disabled={note.trim() === ""}
                >
                  Add comment
                </button>
                <button
                  type="button"
                  className="journey-viewer-button"
                  onClick={() => {
                    settleDraft();
                    noteRef.current = "";
                    setNote("");
                    onComposingChange(false);
                  }}
                >
                  Cancel
                </button>
              </div>
            </>
          ) : (
            <p className="journey-comments-empty" role="status">
              Select a passage in the page, source, or preview to comment on it.
            </p>
          )}
        </form>
      )}

      <div className="journey-comments-body">
        {comments.length === 0 ? (
          !composing && (
            <p className="journey-comments-empty">
              Select a passage in the file, then press Comment (Alt+Shift+C) to add it here.
            </p>
          )
        ) : (
          <ol className="journey-comments-list" aria-label="Collected comments">
            {comments.map((item) => {
              const anchorLabel = formatAnchor(item.anchor);
              return (
                <li key={item.id} className="journey-comments-item">
                  <div className="journey-comments-item-head">
                    <span className="journey-comments-anchor">{anchorLabel}</span>
                    <button
                      type="button"
                      className="journey-comments-icon-btn"
                      aria-label={`Remove comment on ${anchorLabel}`}
                      onClick={() => {
                        onRemoveComment(item.id);
                        setStatusMessage(`Removed comment on ${anchorLabel}.`);
                      }}
                    >
                      <Trash2 className="size-3.5" aria-hidden />
                    </button>
                  </div>
                  <blockquote className="journey-comments-quote">{item.quote}</blockquote>
                  <p className="journey-comments-note">{item.note}</p>
                </li>
              );
            })}
          </ol>
        )}
      </div>

      {formatted.didNotFit !== null && (
        <p className="journey-comments-limit" role="status">
          Over the {COMMENT_DRAFT_MAX_CHARS.toLocaleString("en-US")}-character draft limit:{" "}
          {formatted.didNotFit}
        </p>
      )}

      <div className="journey-comments-foot">
        <button
          type="button"
          className="journey-viewer-button journey-comments-submit"
          disabled={comments.length === 0 || submitting}
          onClick={() => void onPutClick()}
        >
          <Send className="size-3.5" aria-hidden />
          {submitting ? "Placing draft…" : submitLabel}
        </button>
        {comments.length > 0 && (
          <button
            type="button"
            className="journey-viewer-button"
            disabled={submitting}
            onClick={() => {
              onClearComments();
              setStatusMessage("Cleared all comments.");
            }}
          >
            Clear
          </button>
        )}
      </div>
    </aside>
  );
}
