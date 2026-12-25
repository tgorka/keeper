import { SquarePen } from "lucide-react";
import { type MouseEvent, useCallback, useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { logFailure } from "@/lib/failure";
import type { PaperTheme } from "@/lib/keeperbook/page-style";
import type { OrdinaryNote, Shelf } from "@/lib/keeperbook/shelf";
import { BackButton, ShelfBar, ThemeButton } from "./shelf-header";
import { NOTE_NOT_HERE } from "./words";

/** The note's words without the properties at their head. */
export function bodyOf(markdown: string): string {
  return markdown.replace(/^\uFEFF?---[ \t]*\r?\n(?:[\s\S]*?\r?\n)?---[ \t]*(?:\r?\n|$)\s*/, "");
}

export interface NoteReaderProps {
  readonly shelf: Shelf;
  readonly note: OrdinaryNote;
  readonly epoch: number;
  readonly theme: PaperTheme;
  readonly onTheme: ((theme: PaperTheme) => void) | undefined;
  readonly onBack: () => void;
  readonly onEditNote: ((note: OrdinaryNote) => void) | undefined;
}

/**
 * An ordinary note, to be read. keeper's own Markdown rendering, read only and cut off from everything: no
 * picture is loaded, no link is followed.
 */
export function NoteReader({
  shelf,
  note,
  epoch,
  theme,
  onTheme,
  onBack,
  onEditNote,
}: NoteReaderProps) {
  const back = useRef<HTMLButtonElement>(null);
  /** `undefined` while it is read, `null` when it is not on this device. */
  const [text, setText] = useState<string | null | undefined>(undefined);

  const read = useCallback(async () => {
    try {
      return await shelf.noteText(note);
    } catch (error) {
      logFailure("keeperbook.note")(error);
      return null;
    }
  }, [shelf, note]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: a new `epoch` may have brought the note
  useEffect(() => {
    let gone = false;
    void read().then((next) => {
      if (!gone) {
        // A note that is being read is not taken away again.
        setText((before) => next ?? before ?? null);
      }
    });
    return () => {
      gone = true;
    };
  }, [read, epoch]);

  useEffect(() => back.current?.focus({ preventScroll: true }), []);

  return (
    <section
      aria-label={note.title}
      className="flex min-h-0 flex-1 flex-col"
      onKeyDown={(event) => {
        if (event.key === "Escape" && !event.defaultPrevented) {
          event.preventDefault();
          onBack();
        }
      }}
    >
      <ShelfBar>
        <BackButton ref={back} label="Back" onBack={onBack} />
        <h1 title={note.title} className="min-w-0 flex-1 truncate pl-1 text-title">
          {note.title}
        </h1>
        <span className="shrink-0 px-2 text-muted-foreground text-sm">Read only</span>
        {onEditNote !== undefined && (
          <Button
            variant="ghost"
            size="icon"
            className="size-11 rounded-sm text-muted-foreground"
            aria-label="Open in the editor"
            title="Open in the editor"
            onClick={() => onEditNote(note)}
          >
            <SquarePen aria-hidden="true" className="size-5" strokeWidth={1.65} />
          </Button>
        )}
        <ThemeButton theme={theme} onTheme={onTheme} />
      </ShelfBar>
      <section
        aria-label="Note"
        // biome-ignore lint/a11y/noNoninteractiveTabindex: a keyboard has to reach what scrolls
        tabIndex={0}
        className="min-h-0 flex-1 overflow-y-auto outline-none focus-visible:ring-2 focus-visible:ring-ring focus-visible:ring-inset"
      >
        <div className="mx-auto max-w-[680px] p-6 pr-[calc(24px+var(--safe-right))] pb-[calc(24px+var(--safe-bottom))] pl-[calc(24px+var(--safe-left))]">
          {text === null && (
            <div role="status" className="flex flex-col items-start gap-3 text-sm">
              <p>{NOTE_NOT_HERE}</p>
              <Button
                variant="secondary"
                className="h-11 rounded-sm border-0"
                onClick={() => void read().then(setText)}
              >
                Try again
              </Button>
            </div>
          )}
          {typeof text === "string" && <Markdown title={note.title} text={bodyOf(text)} />}
        </div>
      </section>
    </section>
  );
}

/** The preview draws boxes to tick and buttons for its editor; here they show and do nothing. */
function refuseControls(event: MouseEvent): void {
  if ((event.target as Element).closest("input, button, select, textarea, a") !== null) {
    event.preventDefault();
    event.stopPropagation();
  }
}

function Markdown({ title, text }: { readonly title: string; readonly text: string }) {
  const host = useRef<HTMLDivElement>(null);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    const element = host.current;
    if (element === null) {
      return;
    }
    let gone = false;
    let destroy: (() => void) | null = null;
    void (async () => {
      const { mountMarkdownPreview } = await import("@/components/viewers/markdown-preview");
      if (gone) {
        return;
      }
      const pane = await mountMarkdownPreview(element, text, {
        vaultId: null,
        // Never an address of the note's: a picture shows its name and where it was looked for.
        assetUrl: () => "",
      });
      if (gone) {
        pane.destroy();
        return;
      }
      destroy = pane.destroy;
      pane.view?.contentDOM.setAttribute("aria-label", title);
      setFailed(pane.failure !== null);
    })().catch((error: unknown) => {
      logFailure("keeperbook.reader")(error);
      setFailed(true);
    });
    return () => {
      gone = true;
      destroy?.();
    };
  }, [title, text]);

  return (
    <>
      <div
        ref={host}
        hidden={failed}
        onClickCapture={refuseControls}
        // The reading size of a note is the title step, at the line height of running text.
        className="select-text font-sans [&_.cm-content]:p-0 [&_.cm-content]:font-sans [&_.cm-content]:text-title [&_.cm-content]:font-normal [&_.cm-content]:leading-normal [&_.cm-editor]:outline-none [&_.cm-line]:p-0 [&_.cm-md-table-controls]:hidden! [&_.cm-scroller]:font-sans [&_.cm-scroller]:leading-normal"
      />
      {failed && (
        <pre className="select-text whitespace-pre-wrap break-words font-sans text-sm">{text}</pre>
      )}
    </>
  );
}
