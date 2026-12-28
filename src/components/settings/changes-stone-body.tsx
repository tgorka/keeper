/**
 * One proposed change, whole, on the Changes stone of the map (all-in-river story 4.5): what weighs, its sentences, what is there
 * now and what would be, and under them `Approve` and `Reject`. The record it is made of is folded below, whole as well. After
 * the answer the next change stands here, and what was decided is said.
 *
 * Everything a program wrote is quoted and keeps its direction of writing to itself; only the words around it are keeper's.
 *
 * Loaded ONLY by the press, through `import()` from `src/lib/places/changes.tsx`.
 */
import { TriangleAlert } from "lucide-react";
import { Fragment, useEffect, useId, useMemo, useRef } from "react";
import type { PlaceBodyProps } from "@/components/graph-journey/places/contract";
import {
  HandIn,
  keyedItems,
  NotShown,
  OperationsRecord,
  QuotedData,
  whyRefused,
} from "@/components/settings/change-record";
import { DecideChange } from "@/components/settings/decide-change";
import { FOCUS_RING } from "@/components/ui/focus-ring";
import { framed } from "@/lib/changes/quoted";
import {
  changeSaid,
  type Line,
  moment,
  ruleTextsUnknown,
  type Side,
  spoken,
  TOO_LARGE,
  type Words,
} from "@/lib/changes/words";
import { formatDraftAge } from "@/lib/format-time";
import type { WireProposalVm } from "@/lib/ipc/client";
import type { WireProposalStatus } from "@/lib/ipc/gen/WireProposalStatus";
import { doorSays } from "@/lib/places/changes";
import { proposalsSignal, useSignal } from "@/lib/places/signals";
import {
  CHANGES_PLACE_ID,
  changesDrill,
  sayDecided,
  useLastDecided,
} from "@/lib/stores/changes-stone";
import { RIVER_VIEW, usePrimaryView } from "@/lib/stores/primary-view";
import {
  type Came,
  type Decision,
  isAnswered,
  keyOf,
  NOT_CONFIRMED,
  notNamed,
  proposedChangesStore,
  useProposedChanges,
  waits,
} from "@/lib/stores/proposed-changes";
import { cn } from "@/lib/utils";

/** Where a change stands that is not to be decided any more, or cannot be. */
export const STANDS: Readonly<Record<Exclude<WireProposalStatus, "open">, string>> = {
  approved: "This change was approved.",
  rejected: "This change was rejected. Nothing was changed.",
  expired: "Nobody answered in time, so this change expired. Nothing was changed.",
  superseded: "The program put a newer change in its place. Nothing was changed by this one.",
  unknown: "keeper cannot read this change now, so it cannot be approved here.",
};
export const GONE = "This change is no longer in the list.";
export const NOT_NAMED =
  "It cannot be approved here: it names something this device does not hold.";
export const CANNOT_BE_READ = "It cannot be approved here: keeper cannot read all of it.";
const SAID: Readonly<Record<Decision, string>> = { approve: "Approved", reject: "Rejected" };

export function ChangesStoneBody({ bodyKey }: PlaceBodyProps) {
  // Under a view of keeper's nobody sees this stone.
  const isSeen = usePrimaryView() === RIVER_VIEW;
  const { value, failed } = useSignal(proposalsSignal);
  const last = useLastDecided();
  const proposal = value?.entries.find(({ proposalId }) => proposalId === bodyKey);
  if (!isSeen || bodyKey === undefined) return null;
  return (
    <div data-changes-stone-body="" className="flex min-w-0 flex-col gap-3">
      <p role="status" className="text-muted-foreground text-sm empty:hidden">
        {last}
      </p>
      {proposal !== undefined ? (
        <ChangeCard key={keyOf(proposal)} proposal={proposal} />
      ) : (
        <p role="status" className="text-sm">
          {failed ?? (value === null ? "Reading this change." : GONE)}
        </p>
      )}
    </div>
  );
}

/**
 * After an answer: the change that takes its place in the list, or the list where none waits. One that came to nothing stays, and
 * its card says why. Whoever went on to another change meanwhile hears of it there by its name, and is not brought back; whoever
 * left the stone finds it in the list.
 */
function goOn(from: WireProposalVm, decision: Decision, came: NonNullable<Came>): void {
  const isHere = changesDrill.store.getState().at === from.proposalId;
  if (!isHere && document.querySelector(`[data-place-stone="${CHANGES_PLACE_ID}"]`) === null)
    return;
  const entries = proposalsSignal.get().value?.entries ?? [];
  const current = entries.find(({ proposalId }) => proposalId === from.proposalId);
  // Only this exact revision's card (with `DecideChange` still drawn) shows its own refusal or pending line.
  const showsCard =
    isHere &&
    current !== undefined &&
    keyOf(current) === keyOf(from) &&
    (current.status === "open" || current.status === "expired");
  const name = spoken(changeSaid(from).head);
  const state = proposedChangesStore.getState();
  if (came === "decided") sayDecided(`${SAID[decision]}: ${name}`);
  else if (!showsCard) {
    const sameKey = current !== undefined && keyOf(current) === keyOf(from);
    const alreadyDecided =
      sameKey && (current.status === "approved" || current.status === "rejected");
    if (!(came === "coming" && alreadyDecided)) {
      const why = came === "refused" ? state.refused[keyOf(from)] : NOT_CONFIRMED;
      const whileStatus =
        sameKey && (current.status === "open" || current.status === "expired")
          ? current.status
          : undefined;
      sayDecided(
        `${name}: ${why}`,
        came === "coming" ? { key: keyOf(from), whileStatus } : undefined,
      );
    }
  }
  if (!isHere || came !== "decided") return;
  const at = entries.findIndex(({ proposalId }) => proposalId === from.proposalId);
  const isNext = (one: WireProposalVm) => waits(one, state) && !isAnswered(one, state);
  const before = entries.slice(0, Math.max(0, at)).reverse();
  const next = entries.slice(at + 1).find(isNext) ?? before.find(isNext);
  if (next === undefined) changesDrill.back();
  else changesDrill.open(next.proposalId, next.proposalId);
}

function ChangeCard({ proposal }: { proposal: WireProposalVm }) {
  const headingId = useId();
  const card = useRef<HTMLElement>(null);
  const said = useMemo(() => changeSaid(proposal), [proposal]);
  const { status } = proposal;
  const isOpen = status === "open";
  // It came by a press or by an answer: a screen reader begins with it, and Escape leads from here. Whoever writes somewhere else
  // by now keeps the cursor. After the layout, for the stone itself puts the focus on its way back then (`place-stone.tsx`).
  useEffect(() => {
    const { activeElement } = document;
    const isFree = activeElement === null || activeElement === document.body;
    const isHere = activeElement?.closest(`[data-place-stone="${CHANGES_PLACE_ID}"]`) != null;
    if (isFree || isHere) card.current?.focus({ preventScroll: true });
  }, []);
  const isDecided = useProposedChanges(
    (state) => state.decided[keyOf(proposal)]?.confirmed === "yes",
  );
  // Decided somewhere else while it stood here: what was said of the one before is over.
  useEffect(() => {
    if (!isOpen && !isDecided) sayDecided(null);
  }, [isOpen, isDecided]);

  return (
    <article
      ref={card}
      tabIndex={-1}
      aria-labelledby={headingId}
      className={cn(
        "flex flex-col gap-3 rounded-xl border border-border bg-card p-4 text-sm outline-none focus:border-ring",
        FOCUS_RING,
      )}
    >
      {isOpen && said.first.length > 0 && (
        <ul className="flex flex-col gap-1.5">
          {said.first.map((sentence) => (
            <li key={sentence} className="flex items-start gap-2 text-foreground">
              <TriangleAlert aria-hidden="true" className="mt-0.5 size-4 shrink-0 text-held" />
              <span>{sentence}</span>
            </li>
          ))}
        </ul>
      )}
      <header className="flex flex-col gap-1">
        <h3 id={headingId} className="min-w-0 text-title [overflow-wrap:anywhere]">
          <Says words={said.head} />
        </h3>
        <p className="text-muted-foreground text-xs [overflow-wrap:anywhere]">
          {doorSays(proposal.door)}, for the drive <bdi>{proposal.domain}</bdi>,{" "}
          <time
            dateTime={new Date(proposal.madeAtMs).toISOString()}
            title={new Date(proposal.madeAtMs).toLocaleString()}
          >
            {formatDraftAge(proposal.madeAtMs)}
          </time>
          {isOpen && proposal.expiresAtMs !== null && (
            <>. It waits until {moment(proposal.expiresAtMs)}</>
          )}
          .
        </p>
      </header>

      <ol className="flex flex-col gap-3">
        {keyedItems(said.operations.flat(), ({ says }) => spoken(says)).map(({ key, item }, at) => (
          <li key={key} className="flex flex-col gap-1.5">
            {/* The first is the head of the card. */}
            {at > 0 && (
              <p className="[overflow-wrap:anywhere]">
                <Says words={item.says} />
              </p>
            )}
            <Sides line={item} isOpen={isOpen} />
          </li>
        ))}
      </ol>
      {proposal.eventTimeMs !== null && (
        <p className="text-muted-foreground">
          It says this happened on {new Date(proposal.eventTimeMs).toLocaleString()}.
        </p>
      )}
      {proposal.handIn !== undefined && <HandIn handIn={proposal.handIn} />}

      <NotShown proposal={proposal} />
      {isOpen ? (
        <WhyNot proposal={proposal} />
      ) : (
        <p role="status">{STANDS[status as keyof typeof STANDS]}</p>
      )}
      {(isOpen || status === "expired") && (
        <DecideChange
          proposal={proposal}
          card={card}
          onAnswer={(decision, came) => goOn(proposal, decision, came)}
        />
      )}

      <details className="text-sm">
        <summary className={cn("w-fit cursor-pointer rounded text-muted-foreground", FOCUS_RING)}>
          The whole record
        </summary>
        <div className="mt-2 flex flex-col gap-2 [overflow-wrap:anywhere]">
          <p className="text-muted-foreground text-xs">
            {proposal.domain} — {proposal.server}, via {proposal.door}, change {proposal.proposalId}
            , revision {proposal.revision}
          </p>
          <OperationsRecord proposal={proposal} />
        </div>
      </details>
    </article>
  );
}

/** Why `Approve` is off, where it is. */
function WhyNot({ proposal }: { proposal: WireProposalVm }) {
  const { operations, approvable, leftOut } = proposal;
  const changed = operations.map(whyRefused).find((why) => why !== null);
  const why = leftOut
    ? TOO_LARGE
    : (changed ??
      (notNamed(proposal)
        ? NOT_NAMED
        : !approvable || ruleTextsUnknown(proposal)
          ? CANNOT_BE_READ
          : null));
  return why === null ? null : (
    <p role="status" className="text-held">
      {why}
    </p>
  );
}

function Says({ words }: { words: Words }) {
  return keyedItems(words, (piece) => (typeof piece === "string" ? piece : piece.quote)).map(
    ({ key, item }) =>
      typeof item === "string" ? (
        // Text beside text: in elements of their own the words would be read out as one.
        <Fragment key={key}>{item}</Fragment>
      ) : (
        <QuotedData key={key} text={item.quote} />
      ),
  );
}

/** What is there now and what would be, each to its end: nothing is cut above `Approve`. */
function Sides({ line: { now, next, generated }, isOpen }: { line: Line; isOpen: boolean }) {
  return (
    <>
      {/* Once it is decided nobody can say here what was there before. */}
      {isOpen && now !== undefined && <SideOf label="Now" side={now} />}
      {next !== undefined && (
        <SideOf label={generated ? "Then, written by a model" : "Then"} side={next} />
      )}
    </>
  );
}

function SideOf({ label, side }: { label: string; side: Side }) {
  return (
    <figure className="flex flex-col gap-0.5">
      <figcaption className="text-muted-foreground text-xs">{label}</figcaption>
      {side.is === "text" && side.text !== "" ? (
        <blockquote
          data-slot="change-text"
          className="isolate overflow-hidden whitespace-pre-wrap rounded-md border border-border bg-background px-3 py-2 [overflow-wrap:anywhere] [unicode-bidi:plaintext]"
        >
          {framed(side.text)}
        </blockquote>
      ) : (
        <p>
          {side.is === "text" ? (
            "An empty text"
          ) : side.is === "taken" ? (
            <>
              The text of <Says words={side.from} />
            </>
          ) : side.is === "nothing" ? (
            "Nothing"
          ) : (
            "keeper does not know here what is there now"
          )}
        </p>
      )}
    </figure>
  );
}
