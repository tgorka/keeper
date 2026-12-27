/**
 * The note stub, at the only moment it will ever be written (Story 42.4,
 * FR-142, UX-DR51).
 *
 * Nobody documents a meeting an hour later. The minute a recording stops is the
 * entire window in which anything will be written about it, so finalize composes
 * a markdown stub — prefilled with what keeper already knows — and this is the
 * surface that puts a cursor in it. It renders inside the recording summary
 * card, never as a second card beside it: the card is already what the user is
 * looking at, and a note that arrives in its own container is a note that
 * arrives somewhere else.
 *
 * **The user edits the body and only the body.** The stub's frontmatter is the
 * notes subsystem's frontmatter, and AC1 requires it to round-trip through
 * `Frontmatter::parse` with every key read back unchanged — a promise no
 * textarea can keep. `RecordingNoteStubVm` therefore carries the whole file
 * plus `bodyOffset`, the exact position where the body begins, in UTF-16 code
 * units so it indexes a JavaScript string directly. This surface splits there
 * once, edits only the tail, and sends back `head + draft`, so keeper's own
 * block returns byte-identical and cannot be damaged from here. The offset is
 * used, never re-derived: parsing frontmatter is Rust's job in this story.
 *
 * **There is no Save button**, matching the notes editor ("there is no save
 * button anywhere in the product"). Words are committed two ways:
 * - Blur commits a dirty draft through `recordingNoteStubSave`, the idiom the
 *   approval row's inline editor already uses. Without it, clicking Reveal in
 *   Finder or switching views would silently eat the one paragraph this entire
 *   story exists to capture.
 * - Escape saves a dirty draft FIRST, then always dismisses. `recordingNoteStubDismiss`
 *   deletes only a file still byte-identical to what keeper composed, so the
 *   save is what makes the deletion decision honest: an untouched stub is gone
 *   (an archive full of empty notes is worse than one with none), and a written
 *   one is on disk before anything is allowed to look at it. A save that fails
 *   cancels the dismissal outright — deleting a stub whose replacement never
 *   landed is the one unrecoverable move on this surface.
 *
 * A draft neither of them wrote outlives this surface (`kept-drafts.ts`): a link
 * from another program takes the person away with no blur of theirs, and a write
 * can fail behind them. It is found by the recording's own id, whatever folder
 * the recording is in by then, and goes once it is written.
 *
 * The deletion decision itself is deliberately NOT taken here. This surface's
 * whole job is to make the disk tell the truth about what the user typed, and
 * then report which way Rust went.
 *
 * A stub that could not be written resolves to `null`: the area is simply
 * absent, and the recording summary around it is untouched. Finalize already
 * succeeded, the card still says so, and nothing here is ever allowed to make a
 * finalized recording look like a failure — which is also why a failed
 * *resolution* is swallowed rather than surfaced.
 */
import { useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { Textarea } from "@/components/ui/textarea";
import { useUnkeptFile } from "@/lib/close-edits";
import { writesWhenAsked } from "@/lib/draft-writes";
import { logFailure } from "@/lib/failure";
import type { RecordingNoteStubVm } from "@/lib/ipc/client";
import {
  recordingNoteStub,
  recordingNoteStubDismiss,
  recordingNoteStubSave,
} from "@/lib/ipc/client";
import { keepDraft, settleDraft, takeDraft, useKeptDraft } from "@/lib/kept-drafts";
import { HeldWords } from "@/lib/kept-texts";
import { syncErrorMessage } from "@/lib/stores/sync";

/** The stub's heading — names what the box is for, in the recording voice. */
export const NOTE_STUB_HEADING = "Note about this recording";

/** Accessible name for the body field (the heading is decorative beside it). */
export const NOTE_STUB_BODY_LABEL = "Note about this recording";

/** Where the note lives when the destination resolved to a notes vault. */
export const NOTE_STUB_IN_VAULT_LABEL = "in your notes";

/** Where it lives when no vault destination resolved: beside the recording, in
 *  the session folder's parent. A real file at a real path — not a degraded
 *  case, just a different one. */
export const NOTE_STUB_BESIDE_LABEL = "beside the recording";

/** The one-line hint under the field: what the key does, and the honest
 *  consequence of not writing anything. Stated up front, because a note that
 *  vanishes without warning is a note the user will not trust next time. */
export const NOTE_STUB_HINT = "Esc closes this. A note you don't write isn't kept.";

/** The caption while a write is in flight. */
export const NOTE_STUB_SAVING = "Saving…";

/** The caption once a write landed — the notes editor's one-word feedback. */
export const NOTE_STUB_SAVED = "Saved";

/** Last-resort message when a rejection carries no readable sentence. */
export const NOTE_STUB_UNKNOWN_ERROR = "keeper could not save this note.";

/** Over unsaved words that came back to a note someone else changed meanwhile. */
export const NOTE_STUB_CHANGED =
  "This note changed while you were away. Here is your unsaved text, not the note's.";
/** The two ways out of that, each the person's own. */
export const NOTE_STUB_SAVE_MINE = "Save my text over it";
export const NOTE_STUB_TAKE_THEIRS = "Take the changed note";

/** Test id for the editable body (the autofocus target — UX-DR51). */
export const NOTE_STUB_BODY_TESTID = "recording-note-stub-body";

/** Test id for the hint / status caption. */
export const NOTE_STUB_HINT_TESTID = "recording-note-stub-hint";

/** Test id for the line left behind when a written note was kept. */
export const NOTE_STUB_KEPT_TESTID = "recording-note-stub-kept";

/** Test id for a Rust-composed refusal, rendered verbatim. */
export const NOTE_STUB_FAULT_TESTID = "recording-note-stub-fault";

export interface RecordingNoteStubProps {
  /** The session folder the stub is resolved from, and the key all three
   *  commands take. The card's CURRENT folder: a rename moves the session
   *  (Story 40.4) while the stub stays put in the parent, and resolution walks
   *  from the manifest at this folder to the note carrying its session id. */
  folder: string;
}

const draftKey = (sessionId: string) => `recording-note ${sessionId}`;

export function RecordingNoteStub({ folder }: RecordingNoteStubProps) {
  const [stub, setStub] = useState<RecordingNoteStubVm | null>(null);
  const [draft, setDraft] = useState("");
  // How the dismissal went, or `null` while the note is still open.
  const [outcome, setOutcome] = useState<"deleted" | "kept" | null>(null);
  const [busy, setBusy] = useState(false);
  const [dismissing, setDismissing] = useState(false);
  const [saved, setSaved] = useState(false);
  // A Rust-authored refusal, rendered verbatim where the words it is about are.
  const [fault, setFault] = useState<string | null>(null);

  const bodyRef = useRef<HTMLTextAreaElement>(null);
  // The resolved stub, readable from the fetch callback so a late resolve can
  // tell "the same session again" from "a different session in this slot"
  // without a state updater that would have to run side effects to do it.
  const stubRef = useRef<RecordingNoteStubVm | null>(null);
  // True from the first keystroke onward. A re-resolve may never overwrite a
  // draft the user has typed into — not even with what Rust says is on disk,
  // because the words in front of them are the newer truth. The rename editor
  // in the summary card draws the same line.
  const touched = useRef(false);
  // The body Rust last accepted (or composed). Equality with the draft is the
  // definition of "not dirty", so a second blur on committed text writes
  // nothing and an untouched stub is never saved into existence.
  const committedBody = useRef("");
  // The body the person's words were begun over: another only once they are
  // written. Unlike `committedBody` it does not move when a draft comes back.
  const base = useRef("");
  // The draft came back to a note that is another by now (`base`): nothing but
  // the person's own press writes it, no blur and no Escape.
  const [changed, setChanged] = useState(false);
  // The recordings whose note is being written or dismissed: one write of each
  // at a time, so an older one never lands on a newer, also when the card went
  // to another recording and back. A ref, not the `busy` state, because two
  // events inside one React batch both read the pre-render state.
  const inFlight = useRef(new Set<string>());
  /** A blur/commit requested while another save for the same session was in flight. */
  const pendingCommit = useRef<{ sessionId: string; pressed: boolean } | null>(null);
  const dismissingRef = useRef(false);
  const openingToken = useRef({});
  // Which recording's note is shown, counted: a write of the one before that
  // ends late says nothing of this one, and does not hold its writes up.
  const shown = useRef(0);
  // The folder `stub` was asked for. While the card asks for another, nobody
  // knows whether that is this recording moved or the next one, so nothing is
  // written: the words would go into the other recording's note.
  const askedOf = useRef<string | null>(null);
  const words = useRef(draft);
  words.current = draft;
  const outcomeRef = useRef(outcome);
  outcomeRef.current = outcome;
  const changedRef = useRef(changed);
  changedRef.current = changed;
  const folderRef = useRef(folder);
  folderRef.current = folder;
  /** Owned recovery value for the currently opened recording session note, and its edit version. */
  const heldRef = useRef<HeldWords | null>(null);
  const editVersion = useRef(0);
  // The folder whose stub has already been dismissed, so the resolve effect
  // does not re-fetch a note the user just closed — while a DIFFERENT folder
  // still resolves normally.
  const dismissedFolder = useRef<string | null>(null);
  // Focus is offered once. If something else already holds it, this surface
  // does not chase it on the next render.
  const offeredFocus = useRef(false);

  const isDirty =
    stub !== null &&
    outcome === null &&
    (draft !== committedBody.current || inFlight.current.has(stub.sessionId));

  useUnkeptFile(isDirty, stub !== null ? draftKey(stub.sessionId) : undefined, "note");

  useKeptDraft(
    () =>
      stub === null ||
      outcome !== null ||
      (draft === committedBody.current && !inFlight.current.has(stub.sessionId))
        ? null
        : {
            key: draftKey(stub.sessionId),
            kind: "note",
            text: draft,
            base: base.current,
            device: true,
            name: `Recording note: ${stub.filename}`,
            words: heldRef.current ?? undefined,
            version: editVersion.current || 1,
          },
    true,
  );

  // Resolve the stub for the folder this card is currently showing. It arrives
  // one round trip after the card mounts (and again after a rename re-points
  // the card), so this must never overwrite words typed inside that window.
  useEffect(() => {
    if (dismissedFolder.current === folder) {
      return;
    }
    let cancelled = false;
    void (async () => {
      let resolved: RecordingNoteStubVm | null;
      try {
        resolved = await recordingNoteStub(folder);
      } catch (raw) {
        logFailure("recording.noteStub")(raw);
        // A stub that cannot be resolved is absent, not an error: the recording
        // finalized, and this surface is never allowed to say otherwise.
        return;
      }
      if (cancelled || resolved === null) {
        return;
      }
      const body = resolved.contents.slice(resolved.bodyOffset);
      // A different session in the same card slot brings its own note; the
      // previous session's draft belongs to the previous session. The same
      // session re-resolved (a rename, a re-fetch after a save) keeps whatever
      // the user has typed — Rust returns the on-disk contents, so re-seeding
      // an UNTOUCHED draft from it is always the truth.
      const before = stubRef.current;
      const foreign = before !== null && before.sessionId !== resolved.sessionId;
      if (foreign && words.current !== committedBody.current) {
        const key = draftKey(before.sessionId);
        keepDraft(
          {
            key,
            kind: "note",
            text: words.current,
            base: base.current,
            device: true,
            name: `Recording note: ${before.filename}`,
          },
          heldRef.current ?? undefined,
          editVersion.current || 1,
        );
      }
      const kept = takeDraft(draftKey(resolved.sessionId), openingToken.current);
      if (foreign || heldRef.current === null) {
        if (kept !== null) {
          heldRef.current = kept.words;
          editVersion.current = kept.version;
        } else {
          heldRef.current = new HeldWords(
            "recording",
            resolved.sessionId,
            () => `Recording note: ${resolved.filename}`,
          );
          editVersion.current = 0;
        }
      }
      if (foreign || !touched.current) {
        committedBody.current = body;
        base.current = kept?.base ?? body;
        setDraft(kept?.text ?? body);
        setChanged(base.current !== body && kept?.text !== body);
      }
      if (foreign) {
        shown.current += 1;
        setBusy(inFlight.current.has(resolved.sessionId));
        touched.current = false;
        setOutcome(null);
        setSaved(false);
        setFault(null);
        offeredFocus.current = false;
      }
      if (kept !== null) {
        touched.current = true;
      }
      stubRef.current = resolved;
      askedOf.current = folder;
      setStub(resolved);
    })();
    return () => {
      cancelled = true;
    };
  }, [folder]);

  // UX-DR51: the cursor lands in the BODY, not on the card. At the end of what
  // keeper prefilled, because the prefill is context keeper wrote and the
  // user's sentence goes after it — a caret at 0 would shove keeper's own first
  // line down the page on the first keystroke.
  //
  // Guarded on what already has focus: the note arrives a round trip late, and
  // the rename field one click away must not lose the caret mid-word to it.
  useEffect(() => {
    const field = bodyRef.current;
    if (stub === null || field === null || offeredFocus.current) {
      return;
    }
    offeredFocus.current = true;
    const active = document.activeElement;
    if (active !== null && active !== document.body) {
      return;
    }
    field.focus();
    field.setSelectionRange(field.value.length, field.value.length);
  }, [stub]);

  /**
   * Write the draft, recomposed onto keeper's own frontmatter.
   *
   * `head` is everything before `bodyOffset` — the block this surface renders
   * nowhere and edits never — so what Rust receives round-trips exactly as it
   * composed it, and its byte-identity check keeps meaning what it says.
   */
  const write = async (
    stubNow: RecordingNoteStubVm,
    body: string,
    version: number,
    held: HeldWords | null,
    still: () => boolean,
  ) => {
    await recordingNoteStubSave(
      folderRef.current,
      stubNow.contents.slice(0, stubNow.bodyOffset) + body,
    );
    if (held !== null) settleDraft(held, version);
    if (still()) {
      committedBody.current = body;
      base.current = body;
      setChanged(false);
    }
  };
  /** The write of a recording's note is over, whichever is shown by now. */
  const landed = (sessionId: string) => {
    inFlight.current.delete(sessionId);
    if (stubRef.current?.sessionId === sessionId) {
      setBusy(false);
    }
  };
  /** Whether the note shown now is still the one shown when a write began. */
  const stillShown = () => {
    const mine = shown.current;
    return () => shown.current === mine;
  };

  // On system stop / quit / turn switch while still open, rescue the exact dirty snapshot
  // synchronously BEFORE awaiting `write()` so a hung save IPC cannot prevent shutdown from
  // persisting the words inside Rust's 3 s budget, then settle on success.
  // biome-ignore lint/correctness/useExhaustiveDependencies: reads latest values from refs so registration stays stable.
  useEffect(
    () =>
      writesWhenAsked(async () => {
        const stubNow = stubRef.current;
        const body = words.current;
        const held = heldRef.current;
        if (
          stubNow === null ||
          outcomeRef.current !== null ||
          (body === committedBody.current && !inFlight.current.has(stubNow.sessionId))
        ) {
          return;
        }
        const version = editVersion.current || 1;
        const still = stillShown();
        held?.rescue(body, version, still(), base.current);
        const canSave =
          !changedRef.current &&
          askedOf.current === folderRef.current &&
          !inFlight.current.has(stubNow.sessionId);
        if (!canSave) {
          return;
        }
        inFlight.current.add(stubNow.sessionId);
        setBusy(true);
        setFault(null);
        try {
          await write(stubNow, body, version, held, still);
          if (still() && words.current === body) setSaved(true);
        } catch (raw) {
          logFailure("recording.noteStubSave")(raw);
          held?.rescue(body, version, still(), base.current);
          if (still()) setFault(syncErrorMessage(raw, NOTE_STUB_UNKNOWN_ERROR));
        } finally {
          landed(stubNow.sessionId);
        }
      }),
    [],
  );

  /**
   * Blur commits a dirty draft — the approval editor's idiom. Over a note that
   * changed meanwhile only `pressed`, the person's own word for it, does.
   * If a save is already in flight, queue one follow-up commit so words typed during
   * the first save and followed by another blur are never dropped.
   */
  const commit = async (pressed = false) => {
    const stubNow = stubRef.current;
    if (stubNow === null || outcomeRef.current !== null) {
      return;
    }
    if (inFlight.current.has(stubNow.sessionId)) {
      pendingCommit.current = {
        sessionId: stubNow.sessionId,
        pressed:
          pressed ||
          (pendingCommit.current?.sessionId === stubNow.sessionId && pendingCommit.current.pressed),
      };
      return;
    }
    const body = words.current;
    if (body === committedBody.current) {
      return;
    }
    if ((changedRef.current && !pressed) || askedOf.current !== folderRef.current) {
      return;
    }
    const still = stillShown();
    const version = editVersion.current || 1;
    const held = heldRef.current;
    inFlight.current.add(stubNow.sessionId);
    setBusy(true);
    setFault(null);
    try {
      await write(stubNow, body, version, held, still);
      if (still() && words.current === body) {
        setSaved(true);
      }
    } catch (raw) {
      logFailure("recording.noteStubSave")(raw);
      // Rescue the exact failed version immediately so a kill later cannot lose it.
      held?.rescue(body, version, still(), base.current);
      if (!still()) {
        return;
      }
      // `syncErrorMessage`, never `String(raw)`: an IPC rejection is a
      // `{ code, message }` object and stringifying one prints
      // "[object Object]" exactly where the reason belongs. The draft stays on
      // screen — a failed write whose text is gone loses the words twice.
      setFault(syncErrorMessage(raw, NOTE_STUB_UNKNOWN_ERROR));
    } finally {
      landed(stubNow.sessionId);
      const queued = pendingCommit.current;
      if (
        still() &&
        outcomeRef.current === null &&
        queued !== null &&
        queued.sessionId === stubNow.sessionId
      ) {
        pendingCommit.current = null;
        if (words.current !== committedBody.current) {
          void commit(queued.pressed);
        }
      }
    }
  };

  /**
   * Escape: make the disk true, then hand the decision to Rust.
   *
   * Editing is disabled synchronously during dismissal, and if any newer version
   * arrives while the save or dismissal is in flight (e.g. a concurrent edit),
   * dismissal aborts and the newer words stay open and rescued.
   */
  const dismiss = async () => {
    const stubNow = stubRef.current;
    const currentFolder = folderRef.current;
    if (
      stubNow === null ||
      inFlight.current.has(stubNow.sessionId) ||
      changedRef.current ||
      askedOf.current !== currentFolder
    ) {
      return;
    }
    const still = stillShown();
    const startVersion = editVersion.current;
    const version = startVersion || 1;
    const held = heldRef.current;
    const body = words.current;
    const dirtyNow = body !== committedBody.current;
    inFlight.current.add(stubNow.sessionId);
    dismissingRef.current = true;
    setDismissing(true);
    setBusy(true);
    setFault(null);
    try {
      if (dirtyNow) {
        await write(stubNow, body, version, held, still);
      }
      if (!still()) {
        return;
      }
      if (editVersion.current !== startVersion) {
        held?.rescue(words.current, editVersion.current, true, base.current);
        return;
      }
      const deleted = await recordingNoteStubDismiss(currentFolder);
      if (!still()) {
        return;
      }
      if (editVersion.current !== startVersion) {
        // Newer words arrived while dismiss was in flight: keep editor open and preserve them.
        held?.rescue(words.current, editVersion.current, true, base.current);
        return;
      }
      dismissedFolder.current = currentFolder;
      setOutcome(deleted ? "deleted" : "kept");
    } catch (raw) {
      logFailure("recording.noteStubDismiss")(raw);
      if (dirtyNow && body !== committedBody.current) {
        held?.rescue(body, version, still(), base.current);
      }
      if (!still()) {
        return;
      }
      // Either the words never landed or the dismissal did not: the note is
      // still on disk and the draft is still on screen. Stay open rather than
      // trapping the text behind a closed surface.
      setFault(syncErrorMessage(raw, NOTE_STUB_UNKNOWN_ERROR));
    } finally {
      dismissingRef.current = false;
      if (still()) setDismissing(false);
      landed(stubNow.sessionId);
      const queued = pendingCommit.current;
      if (
        still() &&
        outcomeRef.current === null &&
        queued !== null &&
        queued.sessionId === stubNow.sessionId
      ) {
        pendingCommit.current = null;
        if (words.current !== committedBody.current) {
          void commit(queued.pressed);
        }
      }
    }
  };

  // Absent: no stub for this session (never written, or already dismissed).
  // The summary card around this renders in full — the recording succeeded.
  if (stub === null || outcome === "deleted") {
    return null;
  }

  if (outcome === "kept") {
    return (
      <p className="text-muted-foreground text-xs" data-testid={NOTE_STUB_KEPT_TESTID}>
        {`Kept ${stub.inVault ? NOTE_STUB_IN_VAULT_LABEL : NOTE_STUB_BESIDE_LABEL} as ${stub.relativePath}`}
      </p>
    );
  }

  // The one caption under the field. It leads with the honest consequence of
  // writing nothing, and only reports on writing while there is writing to
  // report — the notes editor's rule, for the same reason: a word that
  // flickers on every keystroke is noise rather than information.
  let caption = NOTE_STUB_HINT;
  if (busy) {
    caption = NOTE_STUB_SAVING;
  } else if (saved) {
    caption = NOTE_STUB_SAVED;
  }

  return (
    // Deliberately NOT inside the card's `role="status"` region: a textarea in
    // an aria-atomic live region re-announces the whole card — headline, folder
    // path and all — on every keystroke. The rename editor sits out for the
    // same reason.
    <div className="flex flex-col gap-1">
      <div className="flex items-baseline justify-between gap-2">
        <p className="font-medium text-sm">{NOTE_STUB_HEADING}</p>
        <p className="truncate font-mono text-muted-foreground text-xs">
          {stub.inVault ? NOTE_STUB_IN_VAULT_LABEL : NOTE_STUB_BESIDE_LABEL} · {stub.filename}
        </p>
      </div>
      <Textarea
        ref={bodyRef}
        className="min-h-24 text-sm"
        data-testid={NOTE_STUB_BODY_TESTID}
        aria-label={NOTE_STUB_BODY_LABEL}
        aria-invalid={fault !== null}
        readOnly={dismissing}
        value={draft}
        onChange={(event) => {
          touched.current = true;
          editVersion.current += 1;
          void heldRef.current?.turn;
          const next = event.target.value;
          words.current = next;
          setDraft(next);
          const savingNow = inFlight.current.has(stub.sessionId);
          if (savingNow || dismissingRef.current) {
            heldRef.current?.rescue(next, editVersion.current, true, base.current);
          } else if (next === committedBody.current && heldRef.current !== null) {
            settleDraft(heldRef.current, editVersion.current);
          }
          // "Saved" describes text that stopped existing the moment it changed,
          // and a refusal is about the words that were sent — retract both as
          // the user types toward something else.
          setSaved(false);
          setFault(null);
        }}
        onKeyDown={(event) => {
          if (event.key !== "Escape") {
            return;
          }
          // Consumed here, the shape the approval editor and the conflict
          // resolver already use, so the keypress that closed the note does not
          // also pop a level of the phone stack behind it (UX-DR28).
          event.preventDefault();
          void dismiss();
        }}
        onBlur={() => {
          void commit();
        }}
      />
      {changed && (
        <div role="alert" className="flex flex-wrap items-center gap-2 text-xs">
          <span className="text-destructive">{NOTE_STUB_CHANGED}</span>
          <Button size="xs" variant="outline" disabled={busy} onClick={() => void commit(true)}>
            {NOTE_STUB_SAVE_MINE}
          </Button>
          <Button
            size="xs"
            variant="ghost"
            disabled={busy}
            onClick={() => {
              editVersion.current += 1;
              if (heldRef.current !== null) settleDraft(heldRef.current, editVersion.current);
              setDraft(committedBody.current);
              base.current = committedBody.current;
              touched.current = false;
              setChanged(false);
              setFault(null);
            }}
          >
            {NOTE_STUB_TAKE_THEIRS}
          </Button>
        </div>
      )}
      {fault === null ? (
        !changed && (
          <p className="text-muted-foreground text-xs" data-testid={NOTE_STUB_HINT_TESTID}>
            {caption}
          </p>
        )
      ) : (
        <p role="alert" className="text-destructive text-xs" data-testid={NOTE_STUB_FAULT_TESTID}>
          {fault}
        </p>
      )}
    </div>
  );
}
