/**
 * Unsaved text that outlives its editor (companion E04, D-51).
 *
 * A `keeper://` link another program opens moves the main window to another view, and no person
 * pressed anything: the editor on the view before goes away with whatever was typed in it. That
 * opening is harmless only if the text is not lost, so {@link leaveKeepingDrafts} has every editor
 * that saves on blur save, and one that uses {@link useKeptDraft} hands its unsaved text over as it
 * unmounts. The same editor takes it back with {@link takeDraft} when the person returns.
 *
 * In memory only, and never a second copy of what is on disk: an editor that is left any other way
 * keeps nothing here, unless it asks to (`always`). What is kept must never be worse than its loss,
 * so an editor answers nothing while it loads, saves or sends, and nothing outlives the account or
 * the drive it belongs to ({@link purgeDrafts}), nor the turn it was typed in ({@link turnIsOver}).
 */
import { useCallback, useLayoutEffect, useRef } from "react";
import { flushSync } from "react-dom";
import { toast } from "sonner";
import { keptDraftsChanged } from "./close-edits";
import { handsOver, typedOn } from "./hand-over";
import { followEnds, isEnded } from "./kept-accounts";
import { HeldWords, markPreAnswerEdit, type Turn, turnNow } from "./kept-texts";
import { saysWhatItHolds } from "./work-at-close";

/** Unsaved text and what it belongs to: a key no other thing a person edits has. */
export interface Unsaved {
  key: string;
  kind?: "session" | "note" | "node" | "file" | "message";
  text: string;
  /** What the text was before the person changed it, for an editor that must see it moved. */
  base?: string;
  /** Whether it is this device's own, of no account and no drive. */
  device?: boolean;
  /** Human-readable name when rescued to disk. */
  name?: string;
}

/** One kept draft owned by its opening's recovery value and turn. */
export interface KeptDraft extends Unsaved {
  readonly turn: Turn;
  readonly words: HeldWords;
  readonly version: number;
}

interface MountedDraft {
  readonly latest: {
    current: () => (Unsaved & { words?: HeldWords; version?: number }) | null;
  };
  readonly words: HeldWords;
  readonly meta: { current: Partial<Pick<Unsaved, "kind" | "key" | "name">> };
  readonly version: { current: { n: number; text: string | null } };
}

const kept = new Map<string, KeptDraft>();
/** Mounted `useKeptDraft` editors, snapshotted on turn transitions so pre-answer edits survive under `UNKNOWN`. */
const mounted = new Set<MountedDraft>();
// What stands in an open editor, until this disk has it.
saysWhatItHolds(() =>
  [...mounted].flatMap(({ latest, words, version }) => {
    const typed = latest.current();
    if (typed === null) return [];
    const isKept = (typed.words ?? words).isOnDisk(typed.version ?? version.current.n);
    return isKept && (typed.words !== undefined || version.current.text === typed.text)
      ? []
      : [{ key: typed.key, kind: typed.kind }];
  }),
);
/** Which opening synchronously reserved a draft for its own StrictMode double-effect replay. */
const takenBy = new WeakMap<KeptDraft, object>();
let leaving = false;
let purgeEpoch = 0;
const purgeFollowers = new Set<() => void>();

/** Monotonic counter bumped on every {@link purgeDrafts} and {@link turnIsOver}. */
export function draftsPurgeEpoch(): number {
  return purgeEpoch;
}

/** `follower` runs whenever {@link purgeDrafts} or {@link turnIsOver} clears in-memory drafts. */
export function followDraftsPurge(follower: () => void): () => void {
  purgeFollowers.add(follower);
  return () => {
    purgeFollowers.delete(follower);
  };
}

function bumpPurgeEpoch(): void {
  purgeEpoch += 1;
  for (const follower of purgeFollowers) follower();
}

/** Whether a kept draft for `key` currently lives in this window's in-memory map. */
export function hasKeptDraftForKey(key: string): boolean {
  return kept.has(key);
}

/**
 * Runs `go`, which takes the person to another view, without losing what they were typing. `of` is what goes, where that is not
 * all of the page: the focus stays with whatever else has it.
 */
export function leaveKeepingDrafts(go: () => void, of: Element = document.documentElement): void {
  const { activeElement } = document;
  // Nothing blurs a field that is unmounted, so what saves on blur is told here.
  if (activeElement instanceof HTMLElement && of.contains(activeElement)) activeElement.blur();
  // Already inside an enclosing `leaveKeepingDrafts` flush (for instance when a link or
  // `window.show` calls `setView` and a standing room's `holdViewDoor` also wraps the switch):
  // run inline so we never nest `flushSync` or clear `leaving` before the outer flush completes.
  if (leaving) {
    go();
    return;
  }
  leaving = true;
  try {
    // The editors unmount before this returns, and not in some later render.
    flushSync(go);
  } finally {
    leaving = false;
  }
}

const defaultNameFor = (kind?: Unsaved["kind"]) =>
  kind === "file"
    ? "File"
    : kind === "session"
      ? "Session draft"
      : kind === "node"
        ? "Node edit"
        : kind === "message"
          ? "Message"
          : "Recording note";

const domainFor = (kind?: Unsaved["kind"]) =>
  kind === "file"
    ? "file:embed"
    : kind === "session"
      ? "session"
      : kind === "node" || kind === "message"
        ? kind
        : "recording";

/**
 * Keeps what `unsaved` answers when the editor goes away: while the person is taken elsewhere, or
 * with `always` however it goes, or `"never"`: such an editor is asked only while it stands. Returns
 * `bind()`, for every edit: it locks this editor's turn synchronously on the first one so a pre-answer
 * identity transition can never misattribute words typed early, and says that there is something to
 * hand over ({@link typedOn}).
 */
function nextMountedVersion(entry: MountedDraft, text: string, explicit?: number): number {
  if (explicit !== undefined) return explicit;
  if (entry.version.current.n === 0 || entry.version.current.text !== text) {
    entry.version.current = { n: entry.version.current.n + 1, text };
  }
  return entry.version.current.n;
}

export function useKeptDraft(
  unsaved: () => (Unsaved & { words?: HeldWords; version?: number }) | null,
  always: boolean | "never" = false,
): () => void {
  const latest = useRef(unsaved);
  const meta = useRef<Partial<Pick<Unsaved, "kind" | "key" | "name">>>({});
  const versionRef = useRef<{ n: number; text: string | null }>({ n: 0, text: null });
  // Of whoever works here as this editor begins, however late it speaks.
  const words = useRef<HeldWords>(null);
  words.current ??= new HeldWords(
    "draft",
    "draft",
    () => meta.current.name ?? defaultNameFor(meta.current.kind),
  );
  latest.current = unsaved;
  const bind = useCallback(() => {
    markPreAnswerEdit();
    void words.current?.turn;
    typedOn();
  }, []);
  useLayoutEffect(() => {
    const owned = words.current;
    if (owned === null) return;
    const entry: MountedDraft = { latest, words: owned, meta, version: versionRef };
    mounted.add(entry);
    return () => {
      mounted.delete(entry);
      const left = always !== "never" && (always || leaving) ? latest.current() : null;
      if (left !== null) {
        const { words: own, version, ...rest } = left;
        const ver = nextMountedVersion(entry, rest.text, version);
        if (own === undefined) {
          meta.current = rest;
          owned.entryId = rest.key;
        }
        keepDraft(rest, own ?? owned, ver);
      } else if (versionRef.current.n > 0) {
        // Never implicitly settle/delete a previously rescued draft on unmount: loosen it so
        // only confirmed save/send or explicit user discard ends its recovery copy.
        owned.loosen();
      }
    };
  }, [always]);
  return bind;
}

const wordsFromHere = (unsaved?: Pick<Unsaved, "kind" | "key" | "name">) =>
  new HeldWords(
    domainFor(unsaved?.kind),
    unsaved?.key ?? "note",
    () => unsaved?.name ?? defaultNameFor(unsaved?.kind),
  );

/** Whether any draft currently waits in this window's in-memory kept map or mounted editors. */
export function hasKeptDrafts(): boolean {
  if (kept.size > 0) return true;
  for (const entry of mounted) {
    if (entry.latest.current() !== null) return true;
  }
  return false;
}

/** Whether `words` is currently held in this window's in-memory kept drafts map. */
export function isHeldInDrafts(words: HeldWords): boolean {
  for (const entry of kept.values()) {
    if (entry.words === words) return true;
  }
  return false;
}

/** Keeps `unsaved` though its editor stays, because it shows something else from now on. */
export function keepDraft(
  unsaved: Unsaved,
  words = wordsFromHere(unsaved),
  version = 1,
): KeptDraft {
  const turn = words.turn;
  const entry: KeptDraft = { ...unsaved, turn, words, version };
  // An editor of a turn that is over speaks last: rescue under its own turn, never the next person's.
  if (turn !== turnNow()) {
    rescue(entry, false);
    return entry;
  }
  const displaced = kept.get(unsaved.key);
  if (displaced !== undefined && displaced.words !== words) {
    // Loosen any displaced independent holder so its rescued copy is never orphaned.
    displaced.words.loosen();
  }
  kept.set(unsaved.key, entry);
  // Every kept draft kind (session, node, note, file) persists to Rust recovery storage so it
  // survives a window kill within the same turn while staying held (not duplicated in `offers`).
  rescue(entry, true);
  keptDraftsChanged(kept.values());
  return entry;
}

/** Persist a draft to Rust recovery storage so it survives lock, quit, or window kill. */
function rescue({ text, base, words, version }: KeptDraft, held: boolean) {
  words.rescue(text, version, held, base ?? "");
}

/** Opaque fingerprint of every mounted dirty `useKeptDraft` editor at one point in time. */
export type MountedDraftSnapshot = Map<MountedDraft, string>;

/**
 * Snapshot every currently dirty mounted `useKeptDraft` editor so a flush can detect edits typed
 * while async IPC is in flight before confirming `all = true`.
 */
export function mountedDraftSnapshot(): MountedDraftSnapshot {
  const snap: MountedDraftSnapshot = new Map();
  for (const entry of mounted) {
    const left = entry.latest.current();
    if (left !== null) {
      snap.set(entry, `${left.key}\u0000${left.version ?? ""}\u0000${left.text}`);
    }
  }
  return snap;
}

/** Whether any mounted `useKeptDraft` editor became dirty or changed text/version since `before`. */
export function hasNewMountedEdits(
  before: MountedDraftSnapshot,
  after: MountedDraftSnapshot,
): boolean {
  for (const [entry, value] of after) {
    if (before.get(entry) !== value) return true;
  }
  return false;
}

/**
 * Synchronously snapshot every mounted dirty `useKeptDraft` editor and every kept draft into
 * Rust's recovery store without clearing in-memory state (E01-REQ-23).
 */
export function rescueAllKeptDrafts(): void {
  for (const entry of mounted) {
    const left = entry.latest.current();
    if (left === null) {
      // Never call `saved()` when `latest()` returns `null` (e.g. transient `sending` or `busy`):
      // only confirmed send/save or explicit discard ends a rescued draft.
      continue;
    }
    const { words: own, version, ...rest } = left;
    const ver = nextMountedVersion(entry, rest.text, version);
    const holder = own ?? entry.words;
    if (own === undefined) {
      entry.meta.current = rest;
      holder.entryId = rest.key;
    }
    holder.rescue(rest.text, ver, true, rest.base ?? "");
  }
  for (const draft of kept.values()) {
    rescue(draft, draft.turn === turnNow());
  }
}

/** Somebody else may work here from now on: rescue mounted & kept drafts under their own turn
 *  (e.g. `UNKNOWN` for pre-answer edits) and clear the in-memory map so none leaks to the next person. */
export function turnIsOver(): void {
  for (const entry of mounted) {
    const left = entry.latest.current();
    if (left === null) continue;
    const { words: own, version, ...rest } = left;
    const ver = nextMountedVersion(entry, rest.text, version);
    const holder = own ?? entry.words;
    if (own === undefined) {
      entry.meta.current = rest;
      holder.entryId = rest.key;
    }
    holder.rescue(rest.text, ver, false, rest.base ?? "");
  }
  for (const draft of kept.values()) rescue(draft, false);
  kept.clear();
  bumpPurgeEpoch();
  keptDraftsChanged(kept.values());
}

/**
 * What was kept for `key`, synchronously reserved for ONE opening: another concurrent opening
 * receives `null` and creates its own independent {@link HeldWords}. A React StrictMode double-effect
 * from the SAME opening passes the same `claimant` token and may replay the reservation once
 * before the microtask deletes it.
 */
export function takeDraft(key: string, claimant?: object): KeptDraft | null {
  const draft = kept.get(key);
  if (!draft) return null;
  if (claimant === undefined) {
    kept.delete(key);
    keptDraftsChanged(kept.values());
    return draft;
  }
  const owner = takenBy.get(draft);
  if (owner !== undefined) {
    return owner === claimant ? draft : null;
  }
  takenBy.set(draft, claimant);
  queueMicrotask(() => {
    if (kept.get(key) === draft && kept.delete(key)) keptDraftsChanged(kept.values());
  });
  return draft;
}

/** Settle the draft owned by `words` up to `version`: never touches another opening's draft by key. */
export function settleDraft(words: HeldWords, version: number): void {
  words.saved(version);
  let removed = false;
  for (const [key, entry] of kept) {
    if (entry.words === words && entry.version <= version) {
      kept.delete(key);
      removed = true;
    }
  }
  if (removed) keptDraftsChanged(kept.values());
}

/**
 * Whether `now`, what stands where `kept` was typed, is not what it was typed over: somebody changed it meanwhile. Theirs is newer and
 * stands. What was typed goes back over it by nobody's hand: it waits among the unsaved texts, and the person is told.
 */
export function isOvertaken(kept: KeptDraft, now: string): boolean {
  if ((kept.base ?? "") === now) return false;
  if (kept.text === now) {
    settleDraft(kept.words, kept.version);
  } else {
    kept.words.rescue(kept.text, kept.version, false, kept.base);
    toast.info(overtaken(kept.name ?? defaultNameFor(kept.kind)), {
      id: `overtaken ${kept.key}`,
      duration: 20_000,
    });
  }
  return true;
}
/** What the person reads then. */
export const overtaken = (name: string): string =>
  `${name} changed while you were away: the newer text stands there, and yours is kept under “Unsaved text”.`;

/** Discard one exact draft object shown in the recovery dialog. */
export function discardDraft(draft: KeptDraft): void {
  draft.words.saved(draft.version);
  if (kept.get(draft.key) === draft && kept.delete(draft.key)) {
    keptDraftsChanged(kept.values());
  }
}

handsOver(rescueAllKeptDrafts);
followEnds(() => {
  for (const draft of [...kept.values()]) if (isEnded(draft.words.nodeId)) discardDraft(draft);
});

/**
 * The device's account or its domains changed: what was kept of any is forgotten, also of those that
 * are still here. A drive that comes back under the same name may be another person's.
 */
export function purgeDrafts(): void {
  for (const draft of kept.values()) {
    if (draft.device !== true) {
      draft.words.loosen();
      kept.delete(draft.key);
    }
  }
  bumpPurgeEpoch();
  keptDraftsChanged(kept.values());
}
