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
import type { KeptTextVm } from "@/lib/ipc/gen/KeptTextVm";
import { discardDraft, type KeptDraft } from "@/lib/kept-drafts";
import { keptTextsStore, letGo, typedAt, UNKNOWN } from "@/lib/kept-texts";
import { COMPANION_VIEW, useOpensHere } from "@/lib/stores/companion-inside";
import { usePrimaryView } from "@/lib/stores/primary-view";

const labels = {
  session: "Agent session",
  note: "Recording note",
  node: "Graph node",
  file: "File",
};

/** A link may have left an editor whose session or file will never open again. */
export function KeptText() {
  const turn = useStore(keptTextsStore, (state) => state.turn);
  const allDrafts = useSyncExternalStore(followEdits, keptDrafts);
  // What an earlier run left here: its file may be gone, and this is where it is read then.
  const offers = useStore(keptTextsStore, (state) => state.offers);
  const ofNobody = useStore(keptTextsStore, (state) => state.ofNobody);
  const activeTurn = turn ?? UNKNOWN;
  const drafts = allDrafts.filter((draft) => draft.turn === activeTurn);
  // Nothing of keeper's lies over the companion's client (AA/AD-5): it is there again on any other view.
  const onCompanion = usePrimaryView() === COMPANION_VIEW;
  const besideClient = useOpensHere() && onCompanion;
  if (besideClient || drafts.length + offers.length === 0) return null;
  return <Recovery key={activeTurn} drafts={drafts} offers={offers} ofNobody={ofNobody} />;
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
              "Only this window has the drafts. Copy any text you want to keep before quitting. "}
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
            title: labels[draft.kind ?? "session"],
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
