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
  keepWords,
  onApprove,
  onDiscard,
  onSaveEdit,
  ownDraftsStore,
  requery,
  rowKey,
  useOwnDrafts,
} from "@/components/approval/own-drafts";
import type { PlaceBodyProps } from "@/components/graph-journey/places/contract";
import { Button } from "@/components/ui/button";
import { FOCUS_RING } from "@/components/ui/focus-ring";
import { Textarea } from "@/components/ui/textarea";
import { useUnkeptFile } from "@/lib/close-edits";
import { writesWhenAsked } from "@/lib/draft-writes";
import { formatDraftAge } from "@/lib/format-time";
import { goToView } from "@/lib/go-to-view";
import type { ApprovalDraftVm } from "@/lib/ipc/client";
import { keepDraft, settleDraft, takeDraft, useKeptDraft } from "@/lib/kept-drafts";
import { HeldWords } from "@/lib/kept-texts";
import { openRoom } from "@/lib/open-room";
import { accountsStore, useAccountsStore } from "@/lib/stores/accounts";
import {
  draftsStoneStore,
  isOwnRow,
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
  // The card comes under the pointer only now, its code with it: no press from before is meant for it.
  useLayoutEffect(rowsMoved, []);
  if (draft === undefined) return null;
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

/** Whether two answers say the same of a draft to somebody who reads it. */
const sameDraft = (one: ApprovalDraftVm, other: ApprovalDraftVm): boolean =>
  one.body === other.body &&
  one.displayName === other.displayName &&
  one.network === other.network &&
  one.accountUserId === other.accountUserId;

/** What stands in the field and is not the draft's text yet. */
interface Unfinished {
  draft: ApprovalDraftVm;
  text: string;
  /** The text these words were begun over. */
  base: string;
  /** The draft is another one by now, and the person has not looked: neither may take the other's place. */
  clashes: boolean;
  held: HeldWords;
  version: number;
}

const isSignedIn = ({ accountId }: ApprovalDraftVm) =>
  accountsStore.getState().accounts.some((one) => one.accountId === accountId);
const isListed = ({ accountId, roomId }: ApprovalDraftVm) =>
  ownDraftsStore
    .getState()
    .rows.some((one) => one.accountId === accountId && one.roomId === roomId);

const wordsKey = ({ accountId, roomId }: ApprovalDraftVm) =>
  JSON.stringify(["message", accountId, roomId]);
const wordsName = ({ displayName }: ApprovalDraftVm) => `Message for ${displayName}`;

/**
 * Leaving the field puts its words into the draft, as in Approvals. Where they cannot go there they are
 * kept beside it as other unsaved text is, and stand in the field again when the draft is opened.
 * Whether the draft has them.
 */
async function intoDraft({ draft, text, base, clashes, held, version }: Unfinished) {
  // An account that signed out took its drafts along, and these words with them.
  if (!isSignedIn(draft) && !isListed(draft)) {
    settleDraft(held, version);
    return true;
  }
  if (!clashes && (await keepWords(draft, text))) {
    settleDraft(held, version);
    return true;
  }
  const [key, name] = [wordsKey(draft), wordsName(draft)];
  keepDraft({ key, kind: "message", text, base, name }, held, version);
  return false;
}

interface OwnDraftCardProps {
  row: string;
  draft: ApprovalDraftVm;
  /** Whether it still waits: words that are not finished outlive it. */
  waits: boolean;
  busy: boolean;
}

/** The person's own draft: its whole text, and what Approvals does with one by keys alone. */
function OwnDraftCard({ row, draft, waits, busy }: OwnDraftCardProps) {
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

  const text = edit ?? draft.body;
  const changed = text !== draft.body;
  const hasWords = changed && text.trim() !== "";
  const looksAgain = waits && !sameDraft(read, draft);
  const clashes = hasWords && waits && read.body !== draft.body;

  /** Whose words these are is decided with the first of them. */
  const holdWords = (): HeldWords => {
    held.current ??= new HeldWords("message", wordsKey(draft), () => wordsName(draft));
    void held.current.turn;
    return held.current;
  };
  const unfinished = (): Unfinished | null => {
    // Had again, what is on its way could be sent twice.
    if (!hasWords || busy || onItsWay.current) return null;
    const [held, at] = [holdWords(), version.current];
    return { draft, text, base: read.body, clashes, held, version: at };
  };
  const latest = useRef({ unfinished, edit });
  latest.current = { unfinished, edit };
  const isHere = useRef(true);

  const write = (words: string | null) => {
    version.current += 1;
    setEdit(words);
    // At once, and not as the card is drawn next: it may go before that, and would hand over as
    // unfinished what was sent or is not wanted.
    if (words === null) latest.current = { unfinished: () => null, edit: null };
  };
  /** The words are in the draft, went with it, or are not wanted. */
  const settle = () => {
    if (held.current !== null) settleDraft(held.current, version.current);
    write(null);
    setField(null);
  };

  // Text that is not in the draft outlives a quit and a lock like any other.
  useUnkeptFile(hasWords, wordsKey(draft), "message");
  const bind = useKeptDraft(() => {
    const words = latest.current.unfinished();
    if (words === null) return null;
    const { text, base, held, version } = words;
    const [key, name] = [wordsKey(draft), wordsName(draft)];
    return { key, kind: "message", text, base, name, words: held, version };
  });
  useEffect(
    () =>
      writesWhenAsked(() => {
        const words = latest.current.unfinished();
        // Two texts that clash are kept apart, and Rust has these words already.
        if (words === null || words.clashes) return true;
        const written = intoDraft(words);
        setRead({ ...words.draft, body: words.text });
        return written;
      }),
    [],
  );

  const opening = useRef({});
  // biome-ignore lint/correctness/useExhaustiveDependencies: as the card comes, once.
  useLayoutEffect(() => {
    isHere.current = true;
    const kept = takeDraft(wordsKey(draft), opening.current);
    if (kept !== null) {
      [held.current, version.current] = [kept.words, kept.version];
      setEdit(kept.text);
      setField("kept");
      setRead({ ...draft, body: kept.base ?? draft.body });
    }
    // The list may be older than what another window wrote: the first answer is what is read here.
    void requery().then(() => {
      const now = ownDraftsStore
        .getState()
        .rows.find(({ accountId, roomId }) => ownRow(accountId, roomId) === row);
      if (isHere.current && now !== undefined && latest.current.edit === null) setRead(now);
    });
  }, []);
  // However the card goes, a flag, Escape, another view: what is unfinished goes into the draft.
  useEffect(
    () => () => {
      isHere.current = false;
      // StrictMode takes the card away and brings it back at once: nobody left it.
      queueMicrotask(() => {
        const words = isHere.current ? null : latest.current.unfinished();
        if (words !== null) void intoDraft(words);
      });
    },
    [],
  );
  useLayoutEffect(() => {
    draftsStoneStore.getState().hold(row, hasWords);
    return () => draftsStoneStore.getState().hold(row, false);
  }, [row, hasWords]);
  // It came, or says something else now: no press from before is meant for it.
  // biome-ignore lint/correctness/useExhaustiveDependencies: by what the card shows.
  useLayoutEffect(rowsMoved, [draft.body, draft.displayName, waits]);

  const send = async () => {
    const words = unfinished();
    onItsWay.current = true;
    const went = await onApprove({ ...draft, body: text });
    if (went) settle();
    onItsWay.current = false;
    if (went) {
      const open = { label: "Open the room", onClick: () => openRoom(draft) };
      toast(`Your message goes to ${draft.displayName}.`, { action: open });
      return;
    }
    // It did not go, and nobody stands here any more to go on with it.
    if (!isHere.current && words !== null) void intoDraft(words);
  };
  const discard = () => {
    if (rowsJustMoved()) return;
    // Undo gives back what stands here now.
    onDiscard({ ...draft, body: text.trim() === "" ? draft.body : text });
    settle();
  };
  const finish = () => {
    rowsMoved();
    const words = unfinished();
    if (words !== null && !clashes) {
      setRead({ ...draft, body: text });
      void intoDraft(words);
      write(null);
    } else if (changed && !hasWords) {
      // Emptied is thrown away, with Undo, as in Approvals.
      settle();
      void onSaveEdit(draft, text);
    }
    setField(null);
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
          For <bdi>{draft.displayName}</bdi>
        </h3>
        <span className="shrink-0 text-muted-foreground text-xs">
          {formatDraftAge(draft.updatedTs)}
        </span>
      </header>
      <p className="text-muted-foreground [overflow-wrap:anywhere]">
        {draft.network ?? "Matrix"}. You wrote this and did not send it. You send it as{" "}
        <bdi>{draft.accountUserId}</bdi>.
      </p>

      <figure className="flex flex-col gap-1">
        <figcaption className="text-muted-foreground text-xs">
          {changed ? "Your text, as you changed it" : "Your text"}
        </figcaption>
        {field !== null ? (
          <Textarea
            {...NO_TEXT_SUBSTITUTION}
            autoFocus={field === "asked"}
            aria-label={`Edit draft for ${draft.displayName}`}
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
          disabled={busy || !waits || looksAgain || text.trim() === ""}
          onClick={() => void send()}
        >
          {busy ? "Sending…" : "Send"}
        </Button>
        {!waits && (
          <Button type="button" variant="outline" onClick={finish}>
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
        <Button type="button" variant="ghost" disabled={busy || clashes} onClick={discard}>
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
