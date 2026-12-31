/**
 * Every saved state this device knows of, in a dialog (D-125): the way back to a panel that is gone, when no
 * bar of it stands anywhere. Opened by keeper's command; the same list and the same reading as at a panel.
 */
import { useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { Dialog, DialogContent, DialogDescription, DialogTitle } from "@/components/ui/dialog";
import { onPrincipal } from "@/lib/keeperbook/session/principal";
import { cn } from "@/lib/utils";
import { useGate } from "./gate";
import { NoticeLine, useNotice } from "./notice-line";
import { SavedList } from "./saved-list";
import { SavedRead } from "./saved-read";
import { sayOver } from "./say";
import { rowKey, rowLink, type SavedRow, usePanelStates } from "./use-panel-states";

function EveryPanelDialog({
  open,
  onOpenChange,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
}) {
  const [row, setRow] = useState<SavedRow | null>(null);
  const [at, setAt] = useState<string | null>(null);
  // Closed, it says nothing any more, though it stands a moment longer.
  const [notice, say] = useNotice(open);
  const states = usePanelStates(null, "", 0);
  const gate = useGate();
  // Read when the key comes: the dialog's layer may hold the handler of an earlier drawing.
  const reading = useRef(false);
  reading.current = row !== null;
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent
        className="group/pane flex h-[min(640px,80vh)] flex-col gap-3 overflow-hidden p-0 [--pane-ground:var(--popover)] sm:max-w-3xl"
        onEscapeKeyDown={(event) => {
          if (event.isComposing) {
            event.preventDefault();
            return;
          }
          // The innermost first: what is open under a row closes there, then an open state goes back to the list.
          const from = event.target instanceof Element ? event.target : null;
          if (from?.closest("[data-saved-list]")?.querySelector("[data-saved-part]")) {
            event.preventDefault();
            return;
          }
          if (!reading.current) return;
          event.preventDefault();
          setRow(null);
        }}
      >
        <div className="flex flex-col gap-0.5 px-4 pt-4 pr-12">
          <DialogTitle>Saved states of agent surfaces</DialogTitle>
          <DialogDescription className="text-sm text-muted-foreground">
            Open one to look at it, and to restore it where that can be done.
          </DialogDescription>
        </div>
        <div
          className={cn("flex min-h-0 flex-1 flex-col", row === null && "border-t border-border")}
        >
          {/* Over both: what was begun in the list may end while a state is read. */}
          <NoticeLine notice={notice} gate={gate} />
          <div className={cn("flex min-h-0 flex-1 flex-col", row !== null && "hidden")}>
            <SavedList
              states={states}
              at={at}
              shown={row === null}
              surfaceId={null}
              say={say}
              gate={gate}
              onOpen={(next) => {
                say(null);
                setAt(rowKey(next));
                setRow(next);
              }}
            />
          </div>
          {row !== null && (
            <SavedRead
              gate={gate}
              key={rowKey(row)}
              row={row}
              link={rowLink(states, row)}
              surfaceId={null}
              onBack={() => setRow(null)}
              onDone={(notice) => {
                onOpenChange(false);
                if (notice !== null) void sayOver(notice);
              }}
            />
          )}
        </div>
      </DialogContent>
    </Dialog>
  );
}

function EveryPanel({ onGone }: { onGone: () => void }) {
  const [open, setOpen] = useState(true);
  // When who is signed in changes, take the dialog down immediately with no fade-out leak.
  const [cut, setCut] = useState(false);
  useEffect(
    () =>
      onPrincipal(() => {
        setCut(true);
        setOpen(false);
      }),
    [],
  );
  useEffect(() => {
    if (!open) onGone();
  }, [open, onGone]);
  if (cut) return null;
  return <EveryPanelDialog open={open} onOpenChange={setOpen} />;
}

let shown = false;

/** Opens it over whatever view is there; once at a time. */
export function openEveryPanel(): void {
  if (shown) return;
  shown = true;
  const place = document.body.appendChild(document.createElement("div"));
  const root = createRoot(place);
  let gone = false;
  root.render(
    <EveryPanel
      onGone={() => {
        if (gone) return;
        gone = true;
        shown = false;
        // After the dialog gave the focus back.
        setTimeout(() => {
          if (typeof window !== "undefined") root.unmount();
          place.remove();
        }, 200);
      }}
    />,
  );
}
