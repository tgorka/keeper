/**
 * The text a person typed in this file and never saved, as keeper kept it when it was ended: beside the
 * file, and the person's to take or leave (`kept-texts.ts`). It goes into the file's editor on their
 * press alone, and only where that is a draft of their own: not where others write in the file live,
 * and not over a file that is another one by now. There it is shown, to copy from.
 */
import { useEffect, useRef, useState } from "react";
import { toast } from "sonner";
import { useStore } from "zustand";
import { claimText, unclaimText } from "@/lib/close-report";
import { logFailure, sayFailure } from "@/lib/failure";
import type { KeptTextVm } from "@/lib/ipc/gen/KeptTextVm";
import { keptTextsStore, letGo, turnNow, typedAt } from "@/lib/kept-texts";

export const ELSEWHERE_SENTENCE =
  "This text is open in another window of keeper: go on with it there.";
/** Nobody is signed in, and keeper does not know who typed what it kept: it says no more than that. */
export const OF_NOBODY_SENTENCE =
  "An unsaved text of this file is kept here. It was typed before anybody was signed in, so keeper does not know whose it is.";

export interface KeptOfferProps {
  domain: string;
  entryId: string;
  /** The node's `keeper://` link, used to surface recovered comment drafts beside the reopened file. */
  fileLink?: string;
  /** Whether a text editor body offer may be shown for this viewer (defaults to `true`). */
  showFileOffer?: boolean;
  /** The file as it is now. */
  current: string;
  /** Others may write in it live. */
  live: boolean;
  /** Something unsaved is in its editor, or it cannot be written. */
  busy: boolean;
  /** The text is this window's alone now. Whether the editor took it. */
  onPutBack(text: KeptTextVm): boolean;
}

/** What an earlier run kept of the file and its comments, if any waits outside an editor. */
export default function KeptOffer({
  domain,
  entryId,
  fileLink,
  showFileOffer = true,
  ...rest
}: KeptOfferProps) {
  const offers = useStore(keptTextsStore, (state) => state.offers);
  const fileOffer = showFileOffer
    ? offers.find((one) => one.domain === domain && one.entryId === entryId)
    : undefined;
  const commentDomain = `comments:${domain}`;
  const commentOffers = offers.filter(
    (one) =>
      (one.domain === commentDomain && one.entryId === entryId) ||
      (fileLink !== undefined && one.domain === "comments:draft" && one.entryId === fileLink),
  );
  if (fileOffer === undefined && commentOffers.length === 0) return null;
  return (
    <>
      {fileOffer !== undefined && <Offer key={fileOffer.id} offer={fileOffer} {...rest} />}
      {commentOffers.map((commentOffer) => (
        <CommentOffer key={commentOffer.id} offer={commentOffer} />
      ))}
    </>
  );
}

function CommentOffer({ offer }: { offer: KeptTextVm }) {
  const [open, setOpen] = useState(false);
  const [leaving, setLeaving] = useState(false);
  const ofNobody = useStore(keptTextsStore, (state) => state.ofNobody);
  return (
    <section
      aria-label="Unsaved comments on this file"
      className="flex max-h-1/2 shrink-0 flex-col border-b bg-muted/40 text-xs"
    >
      <div className="flex flex-wrap items-center gap-2 px-3 py-2">
        <span role="status">
          {ofNobody
            ? OF_NOBODY_SENTENCE
            : "keeper was closed before your comments on this file were sent. What you typed is kept."}{" "}
          Typed {typedAt(offer)}.
        </span>
        <span className="ml-auto flex flex-wrap gap-1.5">
          <button
            type="button"
            className="journey-viewer-button"
            aria-expanded={open}
            onClick={() => setOpen((shown) => !shown)}
          >
            {open ? "Hide the unsaved comments" : "Show the unsaved comments"}
          </button>
          <button
            type="button"
            className="journey-viewer-button"
            onClick={() => (leaving ? letGo(offer) : setLeaving(true))}
          >
            {leaving ? "Discard for good" : "Discard the unsaved comments"}
          </button>
          {leaving && (
            <button
              type="button"
              className="journey-viewer-button"
              onClick={() => setLeaving(false)}
            >
              Keep them
            </button>
          )}
        </span>
      </div>
      {open && (
        <pre className="min-h-0 flex-1 select-text overflow-auto whitespace-pre-wrap break-words border-t p-3 font-mono">
          {offer.text}
        </pre>
      )}
    </section>
  );
}

function Offer({
  offer,
  current,
  live,
  busy,
  onPutBack,
}: Omit<KeptOfferProps, "domain" | "entryId" | "fileLink" | "showFileOffer"> & {
  offer: KeptTextVm;
}) {
  const [open, setOpen] = useState(false);
  const [leaving, setLeaving] = useState(false);
  const [claiming, setClaiming] = useState(false);
  const claimingRef = useRef(false);
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);
  const ofNobody = useStore(keptTextsStore, (state) => state.ofNobody);
  // Two windows may show one offer: Rust gives it to one of them, before any editor changes.
  // Guard re-entry locally AND deduplicate in `close-report.ts` across mounts; unclaim uses the
  // exact acquisition token so an obsolete reply can never release an active adopted claim.
  const goOn = () => {
    if (claimingRef.current) return;
    claimingRef.current = true;
    setClaiming(true);
    const turn = turnNow();
    claimText(offer, turn)
      .then(
        (claimed) => {
          if (claimed === null) {
            if (mounted.current) toast.info(ELSEWHERE_SENTENCE);
            return;
          }
          // While Rust was asked the person may be another one, or do something else here by now.
          // Else it is offered again, to whoever may have it.
          if (!mounted.current || turn !== turnNow() || !onPutBack(claimed.text)) {
            unclaimText(claimed.text, turn, claimed.claimToken).catch(
              logFailure("journey.keptText"),
            );
          }
        },
        sayFailure("journey.keptText", "keeper could not open the text. It is still kept."),
      )
      .finally(() => {
        claimingRef.current = false;
        if (mounted.current) setClaiming(false);
      });
  };
  const there = offer.text === current;
  useEffect(() => {
    // The file has every word of it: it was saved after all.
    if (there) letGo(offer);
  }, [there, offer]);
  if (there) return null;
  const moved = offer.baseText !== current;
  const why = live
    ? "Others may be writing in this file, so keeper does not put it in by itself: copy what you need."
    : moved
      ? "The file has changed since, so both are kept: copy what you need."
      : null;
  return (
    <section
      aria-label="Unsaved text of this file"
      className="flex max-h-1/2 shrink-0 flex-col border-b bg-muted/40 text-xs"
    >
      <div className="flex flex-wrap items-center gap-2 px-3 py-2">
        <span role="status">
          {ofNobody
            ? OF_NOBODY_SENTENCE
            : "keeper was closed before you saved this file. What you typed is kept."}{" "}
          Typed {typedAt(offer)}.{why !== null && ` ${why}`}
        </span>
        <span className="ml-auto flex flex-wrap gap-1.5">
          <button
            type="button"
            className="journey-viewer-button"
            aria-expanded={open}
            onClick={() => setOpen((shown) => !shown)}
          >
            {open ? "Hide the unsaved text" : "Show the unsaved text"}
          </button>
          {why === null && (
            <button
              type="button"
              className="journey-viewer-button"
              disabled={busy || claiming}
              onClick={goOn}
            >
              Go on with the unsaved text
            </button>
          )}
          <button
            type="button"
            className="journey-viewer-button"
            onClick={() => (leaving ? letGo(offer) : setLeaving(true))}
          >
            {leaving ? "Discard for good" : "Discard the unsaved text"}
          </button>
          {leaving && (
            <button
              type="button"
              className="journey-viewer-button"
              onClick={() => setLeaving(false)}
            >
              Keep it
            </button>
          )}
        </span>
      </div>
      {open && (
        <pre className="min-h-0 flex-1 select-text overflow-auto whitespace-pre-wrap break-words border-t p-3 font-mono">
          {offer.text}
        </pre>
      )}
    </section>
  );
}
