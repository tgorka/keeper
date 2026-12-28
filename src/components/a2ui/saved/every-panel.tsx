/**
 * Every saved state this device knows of, in a dialog (D-125): the way back to a panel that is gone, when no
 * bar of it stands anywhere. Opened by keeper's command; the same list and the same reading as at a panel.
 */
import { useEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { toast } from "sonner";
import { Dialog, DialogContent, DialogDescription, DialogTitle } from "@/components/ui/dialog";
import { cn } from "@/lib/utils";
import type { Notice } from "./panel-bar";
import { SavedList } from "./saved-list";
import { SavedRead } from "./saved-read";
import { wayTo } from "./say";
import { rowKey, type SavedRow, usePanelStates } from "./use-panel-states";

/** What was done, over the window; with the way to the panel where it is not on the screen. */
async function say({ text, undo, surfaceId }: Notice): Promise<void> {
  if (undo) {
    toast(text, { action: { label: "Undo", onClick: () => void undo() } });
    return;
  }
  const show = surfaceId === undefined ? null : await wayTo(surfaceId);
  toast(text, show === null ? undefined : { action: show });
}

function EveryPanel({ onGone }: { onGone: () => void }) {
  const [open, setOpen] = useState(true);
  const [row, setRow] = useState<SavedRow | null>(null);
  const [at, setAt] = useState<string | null>(null);
  const states = usePanelStates(null, "", 0);
  // Read when the key comes: the dialog's layer may hold the handler of an earlier drawing.
  const reading = useRef(false);
  reading.current = row !== null;
  useEffect(() => {
    if (!open) onGone();
  }, [open, onGone]);
  return (
    <Dialog open={open} onOpenChange={setOpen}>
      <DialogContent
        className="group/pane flex h-[min(640px,80vh)] flex-col gap-3 overflow-hidden p-0 [--pane-ground:var(--popover)] sm:max-w-3xl"
        onEscapeKeyDown={(event) => {
          // The innermost first: from an open state back to the list.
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
          className={cn(
            "flex min-h-0 flex-1 flex-col border-t border-border",
            row !== null && "hidden",
          )}
        >
          <SavedList
            states={states}
            at={at}
            shown={row === null}
            surfaceId={null}
            onOpen={(next) => {
              setAt(rowKey(next));
              setRow(next);
            }}
          />
        </div>
        {row !== null && (
          <SavedRead
            key={rowKey(row)}
            row={row}
            surfaceId={null}
            onBack={() => setRow(null)}
            onDone={(notice) => {
              setOpen(false);
              if (notice !== null) void say(notice);
            }}
          />
        )}
      </DialogContent>
    </Dialog>
  );
}

let shown = false;

/** Opens it over whatever view is there; once at a time. */
export function openEveryPanel(): void {
  if (shown) return;
  shown = true;
  const place = document.body.appendChild(document.createElement("div"));
  const root = createRoot(place);
  root.render(
    <EveryPanel
      onGone={() => {
        shown = false;
        // After the dialog gave the focus back.
        setTimeout(() => {
          root.unmount();
          place.remove();
        }, 200);
      }}
    />,
  );
}
