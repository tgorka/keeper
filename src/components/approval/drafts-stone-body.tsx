/**
 * One draft that waits, whole, on the Drafts stone of the map (all-in-river E03-REQ-04): the one place
 * outside Approvals where it can be read to its end, and so be sent from. A program's is the very card
 * Approvals has; the person's own is {@link OwnDraftCard}. What a press does is Approvals' as well
 * (`proposed-drafts.ts`, `own-drafts.ts`), with every guard on it.
 *
 * Loaded ONLY by the press, through `import()` from `src/lib/places/drafts.tsx`.
 */
import { type RefObject, useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { toast } from "sonner";
import { DraftedCard, Warns } from "@/components/approval/drafted-section";
import {
  discardWords,
  keepBeside,
  keepWords,
  listedOf,
  ownWords,
  requery,
  roomNameOf,
  rowKey,
  sendWords,
  useOwnDrafts,
  wordsKey,
  wordsName,
} from "@/components/approval/own-drafts";
import { Coming } from "@/components/coming";
import type { PlaceBodyProps } from "@/components/graph-journey/places/contract";
import { Button } from "@/components/ui/button";
import { FOCUS_RING } from "@/components/ui/focus-ring";
import { Textarea } from "@/components/ui/textarea";
import { useUnkeptFile } from "@/lib/close-edits";
import { forgetReplaced, writesWhenAsked } from "@/lib/draft-writes";
import { KEPT } from "@/lib/field-marks";
import { formatDraftAge } from "@/lib/format-time";
import { goToView } from "@/lib/go-to-view";
import type { ApprovalDraftVm } from "@/lib/ipc/client";
import { settleDraft, takeDraft, useKeptDraft } from "@/lib/kept-drafts";
import type { HeldWords } from "@/lib/kept-texts";
import { openRoom } from "@/lib/open-room";
import { accountsStore, useAccountsStore } from "@/lib/stores/accounts";
import {
  draftsStoneStore,
  isOwnRow,
  NO_NAME_YET,
  ownRow,
  programRow,
  useDraftsStone,
} from "@/lib/stores/drafts-stone";
import { RIVER_VIEW, usePrimaryView } from "@/lib/stores/primary-view";
import {
  openInApprovals,
  rowsJustMoved,
  rowsMoved,
  useDrafted,
} from "@/lib/stores/proposed-drafts";
import { NO_TEXT_SUBSTITUTION } from "@/lib/text-entry";
import { cn } from "@/lib/utils";

export const CHANGED_ELSEWHERE =
  "This draft changed somewhere else meanwhile. Look again before you send it.";
export const GONE_ELSEWHERE =
  "This draft was sent or thrown away somewhere else meanwhile. What you wrote is still here.";

export const ROOM_NOT_KNOWN =
  "keeper does not know yet what this room is called, so it cannot be sent from here.";

export function DraftsStoneBody({ bodyKey }: PlaceBodyProps) {
  // Under a view of keeper's nobody sees this stone, and Approvals there has the draft to itself.
  const isSeen = usePrimaryView() === RIVER_VIEW;
  const box = useRef<HTMLDivElement>(null);
  useFocusInside(box);
  return (
    <div ref={box} data-drafts-stone-body="" className="flex min-w-0 flex-col gap-3">
      {!isSeen || bodyKey === undefined ? null : isOwnRow(bodyKey) ? (
        <OwnDraft key={bodyKey} row={bodyKey} />
      ) : (
        <ProgramDraft key={bodyKey} row={bodyKey} />
      )}
    </div>
  );
}

/**
 * A button that goes with what it did (`I have looked`) leaves the focus nowhere, and the next Escape
 * would lead off the stone: the card has it then.
 */
function useFocusInside(box: RefObject<HTMLDivElement | null>): void {
  useEffect(() => {
    const at = box.current;
    if (at === null) return;
    let isInside = false;
    const came = () => {
      isInside = true;
    };
    // What is taken from the page says no blur; a person who goes elsewhere does.
    const went = ({ relatedTarget }: FocusEvent) => {
      if (relatedTarget !== null || document.activeElement !== document.body) isInside = false;
    };
    const observer = new MutationObserver(() => {
      if (!isInside || document.activeElement !== document.body) return;
      at.querySelector<HTMLElement>("article")?.focus({ preventScroll: true });
    });
    at.addEventListener("focusin", came);
    at.addEventListener("focusout", went);
    observer.observe(at, { childList: true, subtree: true });
    return () => {
      observer.disconnect();
      at.removeEventListener("focusin", came);
      at.removeEventListener("focusout", went);
    };
  }, [box]);
}

function OpenInApprovals({ onClick }: { onClick: () => void }) {
  return (
    <Button type="button" variant="ghost" className="self-start" onClick={onClick}>
      Open in Approvals
    </Button>
  );
}

function ProgramDraft({ row }: { row: string }) {
  const draft = useDrafted(({ drafts }) => drafts?.find(({ id }) => programRow(id) === row));
  const read = useDrafted(({ drafts, failed }) => drafts !== null || failed !== null);
  // The card comes under the pointer only now, its code with it: no press from before is meant for it.
  useLayoutEffect(rowsMoved, []);
  if (draft === undefined) return read ? null : <Coming what="this draft" />;
  return (
    <>
      <DraftedCard draft={draft} />
      <OpenInApprovals onClick={() => openInApprovals(draft.id)} />
    </>
  );
}

function OwnDraft({ row }: { row: string }) {
  const { rows, sending } = useOwnDrafts();
  const isHeld = useDraftsStone(({ unfinished }) => unfinished === row);
  const now = rows.find(({ accountId, roomId }) => ownRow(accountId, roomId) === row);
  const last = useRef<ApprovalDraftVm | undefined>(undefined);
  if (now !== undefined) last.current = now;
  const draft = last.current;
  const signedIn = useAccountsStore(({ accounts }) =>
    accounts.some(({ accountId }) => accountId === draft?.accountId),
  );
  if (draft === undefined || (now === undefined && !(isHeld && signedIn))) return null;
  return (
    <>
      <OwnDraftCard
        row={row}
        draft={draft}
        waits={now !== undefined}
        busy={sending.includes(rowKey(draft.accountId, draft.roomId))}
      />
      <OpenInApprovals onClick={() => goToView("approval")} />
    </>
  );
}

/**
 * Whether two answers say the same of a draft to somebody who reads it. A name that is not known yet says
 * nothing else than the one that comes.
 */
function sameDraft(one: ApprovalDraftVm, other: ApprovalDraftVm): boolean {
  const [name, now] = [roomNameOf(one), roomNameOf(other)];
  return (
    one.body === other.body &&
    one.accountUserId === other.accountUserId &&
    (name === null || now === null || (name === now && one.network === other.network))
  );
}

/** What stands in the field and is not the draft's text yet. */
interface Unfinished {
  draft: ApprovalDraftVm;
  text: string;
  /** The text these words were begun over, as the person read it. */
  base: string;
  /** The draft is another one by now, and the person has not looked: neither may take the other's place. */
  clashes: boolean;
  held: HeldWords;
  version: number;
}

const isSignedIn = ({ accountId }: ApprovalDraftVm) =>
  accountsStore.getState().accounts.some((one) => one.accountId === accountId);

/**
 * The card goes: its words go into the draft, as leaving the field does in Approvals, and that begins
 * here and now. Where another text stands by then, or the disk refuses, they are kept beside it as other
 * unsaved text is, and stand in the field again when the draft is opened.
 */
async function leave({ draft, text, base, clashes, held, version }: Unfinished): Promise<void> {
  // An account that signed out took its drafts along, and these words with them.
  if (!isSignedIn(draft) && listedOf(draft) === undefined) settleDraft(held, version);
  else if (!clashes && (await keepWords(draft, text, [base])) === "written") {
    settleDraft(held, version);
  } else keepBeside(draft, text, base, held, version);
}

interface OwnDraftCardProps {
  row: string;
  draft: ApprovalDraftVm;
  /** Whether it still waits: words that are not finished outlive it. */
  waits: boolean;
  busy: boolean;
}

/** The person's own draft: its whole text, and what Approvals does with one by keys alone. */
function OwnDraftCard({ row, draft, waits, busy: isSending }: OwnDraftCardProps) {
  const headingId = useId();
  // The draft as the person read it: another text, room or account in its place wants a fresh look.
  const [read, setRead] = useState(draft);
  /** What the person changed the text to; `null`: nothing. */
  const [edit, setEdit] = useState<string | null>(null);
  // `kept`: the words were there before the field, which then takes the focus from nobody.
  const [field, setField] = useState<"asked" | "kept" | null>(null);
  const held = useRef<HeldWords | null>(null);
  const version = useRef(0);
  // From the press on, and not only once it is drawn: what is on its way is no unfinished word.
  const onItsWay = useRef(false);
  const [isLeaving, setIsLeaving] = useState(false);
  /** It is being sent or thrown away: nothing is written or pressed here until that has its answer. */
  const busy = isSending || isLeaving;

  const name = roomNameOf(draft);
  const text = edit ?? draft.body;
  const changed = text !== draft.body;
  const hasWords = changed && text.trim() !== "";
  const looksAgain = waits && !sameDraft(read, draft);
  const clashes = hasWords && waits && read.body !== draft.body;

  /** Whose words these are is decided with the first of them. */
  const holdWords = (): HeldWords => {
    held.current ??= ownWords(draft);
    void held.current.turn;
    return held.current;
  };
  const unfinished = (): Unfinished | null => {
    // Had again, what is on its way could be sent twice.
    if (!hasWords || busy || onItsWay.current) return null;
    const [held, at] = [holdWords(), version.current];
    return { draft, text, base: read.body, clashes, held, version: at };
  };
  /** The draft has `words` now. What was written on since stays in the field. */
  const written = ({ draft, text, held, version: at }: Unfinished) => {
    settleDraft(held, at);
    setRead({ ...draft, body: text });
    if (version.current === at) write(null);
  };
  const latest = useRef({ unfinished, edit, written });
  latest.current = { unfinished, edit, written };
  const isHere = useRef(true);

  const write = (words: string | null) => {
    version.current += 1;
    setEdit(words);
    // At once, and not as the card is drawn next: it may go before that, and would hand over as
    // unfinished what was sent or is not wanted.
    if (words === null) latest.current = { ...latest.current, unfinished: () => null, edit: null };
  };
  /** The words are in the draft, went with it, or are not wanted. */
  const settle = () => {
    if (held.current !== null) settleDraft(held.current, version.current);
    forgetReplaced(draft.accountId, draft.roomId);
    write(null);
    setField(null);
  };

  // Typed back to what the draft says, or emptied: what was written of it meanwhile is over, for nobody would miss it.
  const hadWords = useRef(false);
  useLayoutEffect(() => {
    if (hadWords.current && !hasWords && held.current !== null) {
      settleDraft(held.current, version.current);
    }
    hadWords.current = hasWords;
  }, [hasWords]);

  // Text that is not in the draft outlives a quit and a lock like any other.
  const words = wordsKey(draft);
  useUnkeptFile(hasWords, words, "message");
  const bind = useKeptDraft(() => {
    const words = latest.current.unfinished();
    if (words === null) return null;
    const { text, base, held, version } = words;
    const [key, name] = [wordsKey(draft), wordsName(draft)];
    return { key, kind: "message", text, base, name, words: held, version };
  });
  useEffect(
    () =>
      writesWhenAsked(
        async () => {
          const words = latest.current.unfinished();
          // Two texts that clash are kept apart, and Rust has these words already.
          if (words === null || words.clashes) return true;
          const found = await keepWords(words.draft, words.text, [words.base]);
          if (found === "written") latest.current.written(words);
          return found !== "failed";
        },
        // While they are not on their way the editor counts, as any that keeps its words.
        () => (onItsWay.current ? [{ key: words, kind: "message" }] : []),
      ),
    [words],
  );

  const opening = useRef({});
  // biome-ignore lint/correctness/useExhaustiveDependencies: as the card comes, once.
  useLayoutEffect(() => {
    isHere.current = true;
    const kept = takeDraft(wordsKey(draft), opening.current);
    if (kept !== null && kept.text === draft.body) settleDraft(kept.words, kept.version);
    else if (kept !== null) {
      [held.current, version.current] = [kept.words, kept.version];
      setEdit(kept.text);
      setField("kept");
      setRead({ ...draft, body: kept.base ?? draft.body });
    }
    // The list may be older than what another window wrote: the first answer is what is read here.
    void requery().then(() => {
      const now = listedOf(draft);
      if (isHere.current && now !== undefined && latest.current.edit === null) setRead(now);
    });
    // However the card goes, a flag, Escape, another view: what is unfinished goes into the draft. Here,
    // and not a moment later: a composer of the same chat may come with the same drawing, and reads it.
    return () => {
      isHere.current = false;
      const words = latest.current.unfinished();
      if (words !== null) void leave(words);
    };
  }, []);
  useLayoutEffect(() => {
    draftsStoneStore.getState().hold(row, hasWords);
    return () => draftsStoneStore.getState().hold(row, false);
  }, [row, hasWords]);
  // The name that came is what the person reads from here on: another one later wants a fresh look.
  // biome-ignore lint/correctness/useExhaustiveDependencies: as the name comes.
  useEffect(() => {
    if (name === null) return;
    const { displayName, network } = draft;
    setRead((was) => (roomNameOf(was) === null ? { ...was, displayName, network } : was));
  }, [name]);
  // It came, or says something else now: no press from before is meant for it.
  // biome-ignore lint/correctness/useExhaustiveDependencies: by what the card shows.
  useLayoutEffect(rowsMoved, [draft.body, draft.displayName, waits]);

  const send = async () => {
    if (onItsWay.current) return;
    const words = unfinished();
    let isKept = false;
    onItsWay.current = true;
    const went = await sendWords(draft, text, read.body, () => {
      isKept = true;
      if (words !== null) latest.current.written(words);
    });
    if (went) settle();
    onItsWay.current = false;
    if (went) {
      const open = { label: "Open the room", onClick: () => openRoom(draft) };
      toast(`Your message goes to ${name}.`, { action: open });
    } else if (words !== null && !isKept) leftBehind(words);
  };
  /** Nothing came of what was begun with `words`, and nobody stands here any more to go on with them. */
  const leftBehind = ({ draft, text, base, held, version }: Unfinished) => {
    if (!isHere.current) keepBeside(draft, text, base, held, version);
  };
  const discard = async (what: string) => {
    if (onItsWay.current || rowsJustMoved()) return;
    rowsMoved();
    const words = unfinished();
    onItsWay.current = true;
    setIsLeaving(true);
    // Undo gives back what stands here now.
    const went = await discardWords(draft, what, read.body);
    if (went) settle();
    // It is another text after all: that stands here now, and no empty field.
    else if (words === null) write(null);
    onItsWay.current = false;
    setIsLeaving(false);
    if (!went && words !== null) leftBehind(words);
  };
  const finish = () => {
    const words = unfinished();
    const isEmptied = words === null && changed && !busy;
    if (isEmptied && !looksAgain && rowsJustMoved()) return;
    setField(null);
    if (words !== null) {
      rowsMoved();
      if (clashes) return;
      void keepWords(draft, text, [words.base]).then(async (found) => {
        if (found !== "written") return;
        // Where it had gone it is a draft anew, and the card stays on it.
        if (!waits) await requery();
        latest.current.written(words);
      });
    } else if (isEmptied) {
      // Emptied is thrown away, with Undo, as in Approvals; but not a text that came meanwhile, which
      // the person sees only now.
      if (looksAgain) write(null);
      else void discard(read.body);
      rowsMoved();
    }
  };

  return (
    <article
      tabIndex={-1}
      aria-labelledby={headingId}
      className={cn(
        "flex flex-col gap-3 rounded-xl border border-border bg-card p-4 text-sm outline-none focus:border-ring",
        FOCUS_RING,
      )}
    >
      <header className="flex items-baseline justify-between gap-3">
        <h3 id={headingId} className="min-w-0 text-title [overflow-wrap:anywhere]">
          {name === null ? (
            NO_NAME_YET
          ) : (
            <>
              For <bdi>{name}</bdi>
            </>
          )}
        </h3>
        <span className="shrink-0 text-muted-foreground text-xs">
          {formatDraftAge(draft.updatedTs)}
        </span>
      </header>
      <p className="text-muted-foreground [overflow-wrap:anywhere]">
        {name !== null && <>{draft.network ?? "Matrix"}. </>}
        You wrote this and did not send it. You send it as <bdi>{draft.accountUserId}</bdi>.
      </p>

      <figure className="flex flex-col gap-1">
        <figcaption className="text-muted-foreground text-xs">
          {changed ? "Your text, as you changed it" : "Your text"}
        </figcaption>
        {field !== null ? (
          <Textarea
            {...NO_TEXT_SUBSTITUTION}
            {...KEPT}
            autoFocus={field === "asked"}
            aria-label={`Edit draft for ${name ?? "this room"}`}
            // What is on its way is what stands here.
            readOnly={busy}
            value={text}
            onChange={(event) => {
              bind();
              holdWords();
              write(event.target.value);
            }}
          />
        ) : (
          <WholeText>{text}</WholeText>
        )}
      </figure>

      {!waits && <Warns>{GONE_ELSEWHERE}</Warns>}
      {waits && name === null && <Warns>{ROOM_NOT_KNOWN}</Warns>}
      {looksAgain && (
        <>
          <div className="flex flex-wrap items-center gap-2">
            <Warns>{CHANGED_ELSEWHERE}</Warns>
            <Button
              type="button"
              variant="outline"
              onClick={() => {
                if (rowsJustMoved()) return;
                setRead(draft);
                rowsMoved();
              }}
            >
              I have looked
            </Button>
          </div>
          {clashes && (
            <figure className="flex flex-col gap-1">
              <figcaption className="text-muted-foreground text-xs">
                The draft as it is now. Once you have looked, yours takes its place.
              </figcaption>
              <WholeText>{draft.body}</WholeText>
            </figure>
          )}
        </>
      )}

      <div className="flex flex-wrap items-center gap-2">
        <Button
          type="button"
          disabled={busy || !waits || looksAgain || name === null || text.trim() === ""}
          onClick={() => void send()}
        >
          {isSending ? "Sending…" : "Send"}
        </Button>
        {!waits && (
          <Button type="button" variant="outline" disabled={busy} onClick={finish}>
            Keep it as a draft
          </Button>
        )}
        {waits && (
          <Button
            type="button"
            variant="outline"
            disabled={busy}
            onClick={() => {
              if (field !== null) return finish();
              setField("asked");
              rowsMoved();
            }}
          >
            {field !== null ? "Done" : "Edit"}
          </Button>
        )}
        {waits && changed && (
          <Button
            type="button"
            variant="ghost"
            disabled={busy}
            onClick={() => {
              settle();
              rowsMoved();
            }}
          >
            Undo my changes
          </Button>
        )}
        <Button
          type="button"
          variant="ghost"
          disabled={busy || looksAgain}
          onClick={() => void discard(text.trim() === "" ? read.body : text)}
        >
          Discard
        </Button>
      </div>
    </article>
  );
}

/** The text to its end, never cut: Send stands under it. */
function WholeText({ children }: { children: string }) {
  return (
    <blockquote
      data-slot="own-draft-text"
      className="whitespace-pre-wrap rounded-md border border-border bg-background px-3 py-2 [overflow-wrap:anywhere] [unicode-bidi:plaintext]"
    >
      {children}
    </blockquote>
  );
}
