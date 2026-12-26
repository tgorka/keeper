import { useState, useSyncExternalStore } from "react";
import { Button } from "@/components/ui/button";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
  DialogTrigger,
} from "@/components/ui/dialog";
import { followEdits, keptDrafts } from "@/lib/close-edits";
import { dropDraft, type Unsaved } from "@/lib/kept-drafts";

const labels = {
  session: "Agent session",
  note: "Recording note",
  node: "Graph node",
  file: "File",
};

/** A link may have left an editor whose session or file will never open again. */
export function KeptText() {
  const drafts = useSyncExternalStore(followEdits, keptDrafts);
  return drafts.length ? <Recovery drafts={drafts} /> : null;
}

function Recovery({ drafts }: { drafts: readonly Unsaved[] }) {
  const [confirm, setConfirm] = useState<Unsaved | null>(null);
  return (
    <Dialog onOpenChange={() => setConfirm(null)}>
      <DialogTrigger asChild>
        <Button variant="secondary" className="fixed right-4 bottom-4 z-40 shadow">
          Unsaved text ({drafts.length})
        </Button>
      </DialogTrigger>
      <DialogContent className="max-h-[80dvh] overflow-y-auto">
        <DialogHeader>
          <DialogTitle>Unsaved text</DialogTitle>
          <DialogDescription>
            Only this window has these drafts. Copy any text you want to keep before quitting.
          </DialogDescription>
        </DialogHeader>
        {drafts.map((draft) => (
          <section className="space-y-2" key={draft.key}>
            <h3 className="font-medium">{labels[draft.kind ?? "session"]}</h3>
            <pre className="select-text whitespace-pre-wrap break-words rounded bg-muted p-3 font-sans">
              {draft.text || "The text was cleared."}
            </pre>
            {confirm === draft ? (
              <div className="flex gap-2">
                <Button variant="outline" onClick={() => setConfirm(null)}>
                  Keep text
                </Button>
                <Button
                  variant="destructive"
                  onClick={() => {
                    setConfirm(null);
                    dropDraft(draft.key, draft.text);
                  }}
                >
                  Discard permanently
                </Button>
              </div>
            ) : (
              <Button variant="outline" onClick={() => setConfirm(draft)}>
                Discard draft
              </Button>
            )}
          </section>
        ))}
      </DialogContent>
    </Dialog>
  );
}
