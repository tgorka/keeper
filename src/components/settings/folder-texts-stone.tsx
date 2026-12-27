/**
 * Lazy-loaded inline proposed-texts review panel rendered inside a folder stone's face on the
 * River map (all-in-river Epic 2, Story 2.2: E02-REQ-06, D-85).
 *
 * Reuses `FolderTexts` from `proposed-texts.tsx` directly inside dark `.room-river` +
 * `.place-stone-surface` tokens so controls stay crisp in both Light and Dark themes, scrolls
 * inside the 600 px stone face without crowding out the folder header, and closes cleanly on
 * `Back to folder` or `Escape`.
 *
 * Loaded ONLY through dynamic `import()` from `src/lib/contributions/journey-shell.tsx` so zero
 * Settings UI or Tauri IPC enters `journey lazy JS` or the web extension bundle.
 */
import { ChevronLeft } from "lucide-react";
import { type KeyboardEvent, useEffect, useId, useRef } from "react";
import { FolderTexts, TEXTS_NOTE, type TextsFolder } from "@/components/settings/proposed-texts";
import { underDialog } from "@/lib/chord";

export interface FolderTextsStoneProps {
  /** Exact `(server, domain, folder, title)` of the folder stone being reviewed. */
  at: TextsFolder;
  /** Return to the folder stone's file list. */
  onClose(): void;
  /** Refresh the folder stone's graph frame immediately after Approve, Refuse, or Undo. */
  onChanged(): void;
}

const NON_TYPING_INPUT_TYPES = new Set(["checkbox", "radio", "button", "submit", "reset"]);

function isTypingField(target: EventTarget | null): target is HTMLElement {
  if (!(target instanceof HTMLElement)) return false;
  if (target.isContentEditable) return true;
  if (target.matches("textarea, select")) return true;
  if (target instanceof HTMLInputElement) {
    return !NON_TYPING_INPUT_TYPES.has(target.type.toLowerCase());
  }
  return false;
}

export function FolderTextsStone({ at, onClose, onChanged }: FolderTextsStoneProps) {
  const headingId = useId();
  const rootRef = useRef<HTMLElement | null>(null);
  const backRef = useRef<HTMLButtonElement | null>(null);

  // Move focus to `Back to folder` once mounted (deferred past any synchronous `focusAfter`).
  useEffect(() => {
    const raf = requestAnimationFrame(() => {
      const root = rootRef.current;
      if (root === null) return;
      if (root.contains(document.activeElement)) return;
      backRef.current?.focus({ preventScroll: true });
    });
    return () => cancelAnimationFrame(raf);
  }, []);

  const onKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    if (!(event.target instanceof Node) || !event.currentTarget.contains(event.target)) {
      return;
    }
    if (event.key === "Escape") {
      if (event.defaultPrevented || event.nativeEvent.isComposing || underDialog()) {
        return;
      }
      if (event.repeat) {
        event.preventDefault();
        event.stopPropagation();
        return;
      }
      if (isTypingField(event.target)) {
        event.preventDefault();
        event.stopPropagation();
        event.target.blur();
        backRef.current?.focus({ preventScroll: true });
        return;
      }
      event.preventDefault();
      event.stopPropagation();
      onClose();
      return;
    }
    if (event.key !== "Tab" && !event.ctrlKey && !event.metaKey && !event.altKey) {
      event.stopPropagation();
    }
  };

  return (
    <section
      ref={rootRef}
      aria-labelledby={headingId}
      data-folder-texts-stone=""
      data-folder-texts-domain={at.domain}
      data-folder-texts-id={at.folder}
      className="dark room-river place-stone-surface folder-texts-stone"
      onKeyDown={onKeyDown}
    >
      <div className="folder-texts-head">
        <button
          ref={backRef}
          type="button"
          data-folder-texts-back=""
          className="place-stone-act place-stone-act-quiet place-stone-back"
          onClick={(event) => {
            event.stopPropagation();
            onClose();
          }}
        >
          <ChevronLeft className="place-stone-act-icon" aria-hidden />
          <span className="place-stone-act-label">Back to folder</span>
        </button>
        <h4 id={headingId} className="folder-texts-title">
          Proposed texts
        </h4>
      </div>
      <div className="folder-texts-scroll">
        <p className="text-muted-foreground text-xs">{TEXTS_NOTE}</p>
        <FolderTexts at={at} onChanged={onChanged} />
      </div>
    </section>
  );
}
