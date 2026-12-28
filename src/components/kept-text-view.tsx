import { useState, useSyncExternalStore } from "react";
import { useStore } from "zustand";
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
import type { FailedDraftVm } from "@/lib/ipc/gen/FailedDraftVm";
import type { KeptTextVm } from "@/lib/ipc/gen/KeptTextVm";
import { discardDraft, type KeptDraft } from "@/lib/kept-drafts";
import { keptTextsStore, letGo, typedAt, UNKNOWN } from "@/lib/kept-texts";

const labels = {
  session: "Agent session",
  note: "Recording note",
  node: "Graph node",
  file: "File",
  message: "Message",
};

/**
 * Pure recovery UI for unsaved text and failed-save alerts, shared by both the main
 * window (`KeptText`) and standalone journey windows (`journey-main.tsx`) without pulling
 * companion or river-view modules into initial chunks.
 */
export function KeptTextView({ hidden = false }: { hidden?: boolean }) {
  const turn = useStore(keptTextsStore, (state) => state.turn);
  const allDrafts = useSyncExternalStore(followEdits, keptDrafts);
  // What an earlier run left here: its file may be gone, and this is where it is read then.
  const offers = useStore(keptTextsStore, (state) => state.offers);
  const ofNobody = useStore(keptTextsStore, (state) => state.ofNobody);
  const failedDrafts = useStore(keptTextsStore, (state) => state.failedDrafts);
  const activeTurn = turn ?? UNKNOWN;
  const drafts = allDrafts.filter((draft) => draft.turn === activeTurn);
  if (hidden || (failedDrafts.length === 0 && drafts.length + offers.length === 0)) return null;
  return (
    <>
      {failedDrafts.length > 0 && <FailedDraftsAlert failedDrafts={failedDrafts} />}
      {drafts.length + offers.length > 0 && (
        <Recovery key={activeTurn} drafts={drafts} offers={offers} ofNobody={ofNobody} />
      )}
    </>
  );
}

function FailedDraftsAlert({ failedDrafts }: { failedDrafts: readonly FailedDraftVm[] }) {
  return (
    <div
      role="alert"
      aria-label="Unsaved drafts not written to disk"
      className="fixed bottom-4 left-4 z-40 max-w-md rounded-md border border-destructive bg-background px-3 py-2 text-destructive text-xs shadow"
    >
      <p className="font-medium">Could not save unsaved text to disk:</p>
      <ul className="mt-1 list-disc space-y-0.5 pl-4">
        {failedDrafts.map((item) => (
          <li key={item.id}>
            <span className="font-medium">{item.name}</span> — {item.reason}
          </li>
        ))}
      </ul>
      <p className="mt-1 text-muted-foreground">
        Your text stays in memory here. Copy what you need or free disk space before closing.
      </p>
    </div>
  );
}

function Recovery({
  drafts,
  offers,
  ofNobody,
}: {
  drafts: readonly KeptDraft[];
  offers: readonly KeptTextVm[];
  ofNobody: boolean;
}) {
  const [confirm, setConfirm] = useState<KeptDraft | KeptTextVm | null>(null);
  return (
    <Dialog onOpenChange={() => setConfirm(null)}>
      <DialogTrigger asChild>
        <Button variant="secondary" className="fixed right-4 bottom-4 z-40 shadow">
          Unsaved text ({drafts.length + offers.length})
        </Button>
      </DialogTrigger>
      <DialogContent className="max-h-[80dvh] overflow-y-auto">
        <DialogHeader>
          <DialogTitle>Unsaved text</DialogTitle>
          <DialogDescription>
            {drafts.length > 0 &&
              "These unsaved drafts are kept on this computer until you return to them or discard them. "}
            {offers.length > 0 &&
              "The texts of files and notes are kept on this computer: open a file to go on with its text. "}
            {offers.length > 0 &&
              ofNobody &&
              "They were typed here before anybody was signed in, so keeper does not know whose they are."}
          </DialogDescription>
        </DialogHeader>
        {[
          ...drafts.map((draft) => ({
            draft,
            key: draft.key,
            title: draft.name ?? labels[draft.kind ?? "session"],
            discard: () => discardDraft(draft),
          })),
          ...offers.map((offer) => ({
            draft: offer,
            key: offer.id,
            title: `${offer.name}, typed ${typedAt(offer)}`,
            discard: () => letGo(offer),
          })),
        ].map(({ draft, key, title, discard }) => (
          <section className="space-y-2" key={key}>
            <h3 className="font-medium">{title}</h3>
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
                    discard();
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
