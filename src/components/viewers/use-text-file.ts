/**
 * Loading, dirty-tracking and saving one text file (Story 45.6, FR-179, AD-89).
 *
 * # Why a hook and not a component
 *
 * Two surfaces need this and neither is the other: Story 45.4's raw/rendered
 * shell binds the registry's `text` viewer and needs to load, and Story 45.12's
 * note embed loads the same way inside a note. A component would have made one
 * of them mount the other's chrome. A hook lets there be exactly one loader and
 * exactly one save rule under two different frames.
 *
 * # One engine, two coordinate systems
 *
 * Those two surfaces do not address a file the same way. A Files panel holds a
 * **sync profile id** and a profile-relative subpath; a note holds a **notes
 * vault id** and the text between a pair of brackets. Neither is derivable from
 * the other in the webview (AD-65; the resolution is Story 45.18's), so the two
 * commands are genuinely different commands.
 *
 * Which is why the pair the surface DID address comes back out as {@link
 * FileOrigin}: a view over the buffer has to be able to tell new bytes from a
 * new file — an undo stack that spans two files writes one over the other — and
 * the only place that answer cannot go stale is beside the read that produced
 * the bytes.
 *
 * Everything else about them is identical, and everything else is where the
 * bugs live: the generation counter that stops a slow read for the previous
 * file overwriting the current one's buffer, `persisted` being state rather
 * than a ref, the rule that a refused save leaves the buffer dirty and never
 * rolls it back, and the four reasons a save declines out loud. So the commands
 * are a {@link TextFileSource} the caller supplies and {@link useTextBuffer} is
 * the rest — one implementation, and a second surface cannot drift from it by
 * copying it.
 *
 * It is also a separate module from `text-viewer.tsx` so that importing the
 * loader does not import CodeMirror. 45.4's chrome asks whether a file is too
 * big before it decides what to render, and paying several hundred kilobytes
 * for that question would defeat the lazy boundary `note-editor.tsx` set up for
 * NFR-27.
 *
 * # One writer per vault, and neither of them is new
 *
 * AD-89 retired AD-75 and gave the Files surface a write path — through
 * `write_vault_file` + `mark_dirty`, the same path notes use, never a second
 * writer. {@link useTextFile} calls {@link syncWriteEntry} and composes no path
 * of its own: the `subpath` it saves to is the one the listing handed it, and
 * Rust re-resolves it through `keeper_paths::resolve` on every call
 * (AD-65). A note embed's `notes_embed_write` lands on that same
 * `write_vault_file`, after the vault's own containment check.
 *
 * # Declining out loud
 *
 * Every reason this hook can refuse to save — nothing changed, the file is a
 * prefix, the bytes are not text, there is no profile to write into — is logged
 * at `console.info` naming the file and the reason. A save that silently does
 * nothing is DW-162 exactly: the surface looks like it worked, the file did not
 * change, and nothing on the machine says why. `console.debug` would not do,
 * for the same reason `tracing::debug!` does not reach a packaged app's log.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useUnkeptFile } from "@/lib/close-edits";
import { logFailure } from "@/lib/failure";
import { syncReadText, syncWriteEntry, type TextFileVm } from "@/lib/ipc/client";
import { isHeldInDrafts, settleDraft, takeDraft, useKeptDraft } from "@/lib/kept-drafts";
import { HeldWords } from "@/lib/kept-texts";

/** Over unsaved text that came back to a file someone else changed meanwhile. */
export const CHANGED_MEANWHILE =
  "This file changed while you were away. Here is your unsaved text, not the file's: Save twice to replace the file with it.";

/**
 * Which file a buffer was read from, in whichever coordinates its surface
 * addresses files by.
 *
 * **The two hosts do not identify a file the same way, and this does not
 * pretend they do.** A Files panel holds a sync profile id and a
 * profile-relative subpath; a note embed holds a notes vault id and the
 * vault-relative target Rust answered with. Neither is derivable from the other
 * in the webview (AD-65), so this pair is whichever one the surface can prove —
 * it is never assembled, never joined to a root, and never handed to a command,
 * because the commands in {@link TextFileSource.read} / {@link
 * TextFileSource.write} already hold their own coordinates.
 *
 * It exists because a view has to be able to tell NEW BYTES from a NEW FILE, and
 * a display name cannot: story 51.1 made two markdown files with one basename in
 * two directories an ordinary session layout, and a panel replaces its target in
 * place. It comes out of the loader rather than down a second prop chain so it
 * cannot disagree with the buffer it describes.
 */
export interface FileOrigin {
  /**
   * The sync profile id, or the notes vault id — whichever this surface
   * addresses files by — and `null` for a surface that holds neither.
   *
   * Never a note id: a note is a row in a vault's index and this is the vault
   * (or the profile) itself. Never rendered, either; a profile id is a uuid.
   */
  readonly profileOrVaultId: string | null;
  /** The path the buffer was read from, relative to {@link profileOrVaultId}:
   *  a profile-relative subpath, or a vault-relative target. Never absolute
   *  (FR-145). */
  readonly relativePath: string;
}

/**
 * The two commands one surface addresses one file with, plus what to call it.
 *
 * **Must be referentially stable.** {@link useTextBuffer} re-reads whenever this
 * changes, which is exactly right when the file changes and an infinite loop
 * when it does not — so a caller builds it with `useMemo` over the identifiers
 * it is keyed on. Both facades in this repository do; a caller that forgets
 * gets a read per render, which the tests below catch by counting calls.
 */
export interface TextFileSource {
  /**
   * The path this surface addresses the file by, relative to {@link
   * profileOrVaultId}. Never a path that could be absolute (FR-145).
   *
   * Rendered in a sentence and in a log line — and, with the id below, it is
   * also the file's identity ({@link FileOrigin}), which is why it is a path
   * and not a display name.
   */
  readonly label: string;
  /** The profile or vault {@link label} is relative to, or `null` when this
   *  surface has neither. See {@link FileOrigin}. */
  readonly profileOrVaultId: string | null;
  /** Read it, or reject with Rust's sentence. */
  readonly read: () => Promise<TextFileVm>;
  /** Write the whole buffer exactly, or reject with Rust's sentence. */
  readonly write: (content: string) => Promise<void>;
  /**
   * Why this surface cannot address this file at all, or `null`.
   *
   * Not a loading placeholder and not an error from a command: it is the
   * surface admitting up front that it holds no coordinates for this file — a
   * Files panel showing something outside every profile. Non-null
   * short-circuits both halves, so **no command is called**, which matters
   * because the alternative route (reading through an absolute path) would go
   * around Rust's containment check.
   *
   * Two wordings because they appear in two places: `notice` is rendered in
   * place of the file, `reason` completes "not saving <label> — …" in the log.
   */
  readonly unreachable: { readonly notice: string; readonly reason: string } | null;
}

export interface UseTextFileArgs {
  /**
   * The sync profile the file lives in, or `null` when it lives in none.
   *
   * `null` is a real state and not a loading placeholder: a panel can view a
   * file outside every profile, and the honest answer is that it can be neither
   * read nor written through these commands. The hook reports that as an
   * `error` sentence rather than hanging in `loading` forever.
   */
  profileId: string | null;
  /** The profile-relative path the listing produced. Never composed here. */
  subpath: string;
}

export interface UseTextFileResult {
  /** What Rust said about the file, or `null` until the first read resolves. */
  vm: TextFileVm | null;
  /** The buffer as it stands, `""` before the first read resolves. */
  content: string;
  /** Adopt an edit. Marks the file dirty when it differs from what is on disk. */
  setContent: (next: string) => void;
  /** Whether the buffer differs from what was last persisted. */
  dirty: boolean;
  /** The text last read from the file or saved into it. */
  persisted: string;
  /** Write the buffer through Story 45.3's command, and say whether it was
   *  written. Declines, loudly, when it must — see the module doc. `again`
   *  writes a buffer that has not changed. */
  save: (again?: boolean) => Promise<boolean>;
  /** Re-read from disk and replace the buffer. For after an outside write. */
  reload: () => Promise<void>;
  /** A whole sentence, already worded by Rust, or `null`. */
  error: string | null;
  loading: boolean;
  /**
   * Which file these bytes came from — {@link FileOrigin}, carried out of the
   * loader so a view can rebuild on a new FILE without rebuilding on new BYTES.
   */
  loadedFrom: FileOrigin;
}

/**
 * The sentence to show for a rejection.
 *
 * `invoke` guarantees an `IpcError` whose `message` is composed in Rust to be
 * rendered verbatim, so that is what a user should see. Narrowed with `in` and
 * `typeof` rather than asserted: an unchecked cast would read `message` off
 * whatever arrived and put `undefined` on the screen if the contract ever
 * changed, which is exactly the failure the fallback exists to prevent.
 *
 * Nothing here inspects `code`. A rejection only reaches this hook when the
 * listing already said the location was writable, so it is a real fault — a
 * permission, a drive that went out mid-edit — and the honest UI is Rust's own
 * sentence rather than a branch on a string.
 */
function sentence(error: unknown, fallback: string): string {
  if (typeof error === "object" && error !== null && "message" in error) {
    const { message } = error;
    if (typeof message === "string" && message !== "") {
      return message;
    }
  }
  return fallback;
}

/**
 * Load, track and save one file, whatever commands address it.
 *
 * The whole of this module's behaviour lives here; {@link useTextFile} and a
 * note embed's own facade differ only in the {@link TextFileSource} they build.
 */
export function useTextBuffer(source: TextFileSource): UseTextFileResult {
  const [vm, setVm] = useState<TextFileVm | null>(null);
  const [content, setContentState] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  // What is on disk, as far as this hook knows. Separate from `vm.text` because
  // a successful save advances it without a re-read: asking Rust to hand back a
  // megabyte to confirm what we just wrote would double every save.
  //
  // **State and not a ref, and that distinction is load-bearing.** `dirty` is
  // derived from it at render time, so advancing a ref after a save would leave
  // the surface showing unsaved-changes chrome over a file that is on disk —
  // React has no reason to re-render for a mutated ref, and the one state
  // update a successful save does make (`setError(null)`) is a no-op when the
  // error was already null. The test named "is clean again after a save" fails
  // on exactly that mutation and on no other.
  const [persisted, setPersisted] = useState("");
  const [savingCount, setSavingCount] = useState(0);
  // Bumped by `reload` and by a change of file, and checked after every await:
  // a slow read for the previous file must not overwrite the current one's
  // buffer when it finally lands.
  const generation = useRef(0);
  const openingToken = useRef({});
  // Unsaved text is of the file it was loaded from, and of what that file was then: while another
  // one loads, the buffer still holds the one before.
  const draftKey = JSON.stringify(["file", source.profileOrVaultId, source.label]);
  const [loadedKey, setLoadedKey] = useState<string | null>(null);
  /** What the file was when the person's text was begun: another base only once it is saved. */
  const base = useRef("");
  const contentRef = useRef(content);
  contentRef.current = content;
  const persistedRef = useRef(persisted);
  persistedRef.current = persisted;
  const vmRef = useRef(vm);
  vmRef.current = vm;
  const loadingRef = useRef(loading);
  loadingRef.current = loading;
  const loadedKeyRef = useRef(loadedKey);
  loadedKeyRef.current = loadedKey;
  /** Per-generation save queues and in-flight counts so a hung save on one file never blocks another. */
  const saveQueuesRef = useRef(new Map<number, { tail: Promise<void> | null; count: number }>());
  const currentInFlight = () => saveQueuesRef.current.get(generation.current)?.count ?? 0;
  /** Owned recovery value for this opened file buffer, and its monotonic edit counter (`0` = clean base). */
  const heldRef = useRef<HeldWords | null>(null);
  const editVersion = useRef(0);
  const dirtyNow = content !== persisted || (savingCount > 0 && editVersion.current > 0);
  const dirtyRef = useRef(false);
  dirtyRef.current =
    contentRef.current !== persistedRef.current ||
    (currentInFlight() > 0 && editVersion.current > 0);
  useUnkeptFile(dirtyNow && loadedKey === draftKey, draftKey, "file");
  useKeptDraft(() =>
    loading ||
    loadedKey !== draftKey ||
    (content === persisted && (currentInFlight() === 0 || editVersion.current === 0))
      ? null
      : {
          key: draftKey,
          kind: "file",
          text: content,
          base: base.current,
          name: source.label,
          words: heldRef.current ?? undefined,
          version: editVersion.current,
        },
  );
  /** The buffer is a draft over a file that changed since: the next save says so, and no more. */
  const overChanged = useRef(false);

  const releaseHolder = useCallback((next: HeldWords | null) => {
    const prev = heldRef.current;
    if (prev !== null && prev !== next && !isHeldInDrafts(prev)) {
      prev.loosen();
    }
  }, []);

  const setContent = useCallback((next: string) => {
    contentRef.current = next;
    setContentState(next);
    const held = heldRef.current;
    if (held === null) return;
    editVersion.current += 1;
    // Keep edits made during a pending save dirty/rescued even if undone back to old persisted base.
    const savingHere = (saveQueuesRef.current.get(generation.current)?.count ?? 0) > 0;
    if (next !== persistedRef.current || savingHere) {
      held.rescue(next, editVersion.current, true, base.current);
    } else if (!overChanged.current) {
      settleDraft(held, editVersion.current);
    }
  }, []);

  const read = useCallback(async (): Promise<void> => {
    const mine = ++generation.current;
    setSavingCount(0);
    loadingRef.current = true;
    setLoading(true);
    if (source.unreachable !== null) {
      releaseHolder(null);
      heldRef.current = null;
      editVersion.current = 0;
      vmRef.current = null;
      setVm(null);
      contentRef.current = "";
      setContentState("");
      persistedRef.current = "";
      setPersisted("");
      setError(source.unreachable.notice);
      loadingRef.current = false;
      setLoading(false);
      return;
    }
    try {
      const next = await source.read();
      if (generation.current !== mine) {
        return;
      }
      vmRef.current = next;
      setVm(next);
      loadedKeyRef.current = draftKey;
      setLoadedKey(draftKey);
      const text = next.text ?? "";
      const draft = next.binary || next.oversize ? null : takeDraft(draftKey, openingToken.current);
      if (next.binary || next.oversize) {
        releaseHolder(null);
        heldRef.current = null;
        editVersion.current = 0;
      } else if (draft !== null) {
        releaseHolder(draft.words);
        heldRef.current = draft.words;
        editVersion.current = draft.version;
      } else {
        const fresh = new HeldWords(
          `file:${source.profileOrVaultId ?? "local"}`,
          source.label,
          () => source.label,
          source.label,
          draftKey,
        );
        releaseHolder(fresh);
        heldRef.current = fresh;
        editVersion.current = 0;
      }
      base.current = draft?.base ?? text;
      overChanged.current = base.current !== text && draft?.text !== text;
      const initialContent = draft?.text ?? text;
      contentRef.current = initialContent;
      setContentState(initialContent);
      persistedRef.current = text;
      setPersisted(text);
      if (draft !== null && draft.text !== text) {
        draft.words.rescue(draft.text, draft.version, true, base.current);
      }
      // `detail` is not an error — an oversize file opened fine, it just cannot
      // be edited — so only the refusal becomes one. The banner reads `detail`
      // off the VM itself.
      setError(next.binary ? next.detail : overChanged.current ? CHANGED_MEANWHILE : null);
    } catch (failure) {
      logFailure("textFile.read")(failure);
      if (generation.current !== mine) {
        return;
      }
      releaseHolder(null);
      heldRef.current = null;
      editVersion.current = 0;
      vmRef.current = null;
      setVm(null);
      contentRef.current = "";
      setContentState("");
      persistedRef.current = "";
      setPersisted("");
      setError(sentence(failure, `keeper could not read ${source.label}.`));
    } finally {
      if (generation.current === mine) {
        loadingRef.current = false;
        setLoading(false);
      }
    }
  }, [source, draftKey, releaseHolder]);

  useEffect(() => {
    void read();
    return () => {
      generation.current += 1;
      const prev = heldRef.current;
      if (dirtyRef.current && prev !== null && !isHeldInDrafts(prev)) {
        prev.loosen();
      }
    };
  }, [read]);

  const save = useCallback(
    async (again = false): Promise<boolean> => {
      // Capture the exact opening generation and (text, version) snapshot at the moment `save()` is
      // invoked: a queued save must write what was requested, never later unrequested keystrokes, and
      // clean `save(true)` (version 0) must never settle a subsequent user edit (version >= 1).
      const mine = generation.current;
      const requestedText = contentRef.current;
      const requestedVersion = editVersion.current;
      const requestedHeld = heldRef.current;
      const requestedVm = vmRef.current;
      const requestedLoading = loadingRef.current;
      const requestedLoadedKey = loadedKeyRef.current;
      const declined = (reason: string): false => {
        console.info(`keeper: not saving ${source.label} — ${reason}`);
        return false;
      };
      // Static call-time guards: return before touching any generation queue or recovery state so
      // a declined save while switching/reloading files can never settle the previous file's draft.
      if (source.unreachable !== null) {
        return declined(source.unreachable.reason);
      }
      // While another file opens, the buffer still holds the text of the one before.
      if (requestedVm === null || requestedLoading || requestedLoadedKey !== draftKey) {
        return declined("it has not finished opening.");
      }
      if (requestedVm.binary) {
        return declined("its bytes are not text, so there is nothing an editor could write back.");
      }
      if (requestedVm.oversize) {
        return declined(
          `it is ${requestedVm.sizeLabel} and only the first part was loaded; saving would truncate it.`,
        );
      }
      let queue = saveQueuesRef.current.get(mine);
      if (queue === undefined) {
        queue = { tail: null, count: 0 };
        saveQueuesRef.current.set(mine, queue);
      }
      const myQueue = queue;
      // Count every queued + active save synchronously at enqueue time so an earlier save's
      // `finally` never sees `0` while a later save is queued for the same generation.
      myQueue.count += 1;
      if (generation.current === mine) {
        dirtyRef.current = contentRef.current !== persistedRef.current || editVersion.current > 0;
        setSavingCount(myQueue.count);
      }

      const runSave = async (): Promise<boolean> => {
        try {
          if (generation.current !== mine) {
            return false;
          }
          if (requestedText === persistedRef.current && !again) {
            return declined("nothing changed.");
          }
          if (overChanged.current) {
            overChanged.current = false;
            setError(CHANGED_MEANWHILE);
            return declined("it changed since this text was written; a second save replaces it.");
          }
          try {
            await source.write(requestedText);
            // Strictly distinguish clean baseline (version 0) from user edits (version >= 1) so a
            // clean `save(true)` can never settle/drop a later edit `B` at version 1.
            if (requestedHeld !== null && requestedVersion > 0) {
              settleDraft(requestedHeld, requestedVersion);
            }
            if (generation.current !== mine) {
              return true;
            }
            base.current = requestedText;
            persistedRef.current = requestedText;
            // Only now. A rejection must leave the file dirty so the next save tries
            // again, and must never roll the buffer back: losing what someone typed
            // is worse than showing text the disk does not have yet.
            setPersisted(requestedText);
            setError(null);
            return true;
          } catch (failure) {
            logFailure("textFile.save")(failure);
            if (generation.current !== mine) {
              return false;
            }
            setError(sentence(failure, `keeper could not save ${source.label}.`));
            return false;
          }
        } finally {
          myQueue.count = Math.max(0, myQueue.count - 1);
          if (
            generation.current === mine &&
            !loadingRef.current &&
            loadedKeyRef.current === draftKey &&
            heldRef.current === requestedHeld
          ) {
            dirtyRef.current =
              contentRef.current !== persistedRef.current ||
              (myQueue.count > 0 && editVersion.current > 0);
            setSavingCount(myQueue.count);
            // Reconcile once the entire generation queue drains (after either success or failure):
            // if the current buffer matches the final persisted text, settle any remaining version.
            if (
              myQueue.count === 0 &&
              contentRef.current === persistedRef.current &&
              !overChanged.current &&
              heldRef.current !== null &&
              editVersion.current > 0
            ) {
              settleDraft(heldRef.current, editVersion.current);
            }
          }
        }
      };

      const before = myQueue.tail;
      const queued = before === null ? runSave() : before.then(runSave, runSave);
      const settled = queued.then(
        () => undefined,
        () => undefined,
      );
      myQueue.tail = settled;
      void settled.then(() => {
        if (myQueue.tail === settled) {
          myQueue.tail = null;
          if (myQueue.count === 0 && saveQueuesRef.current.get(mine) === myQueue) {
            saveQueuesRef.current.delete(mine);
          }
        }
      });
      return await queued;
    },
    [draftKey, source],
  );

  // One object per file rather than one per render, so a consumer may put it in
  // a dependency array without rebuilding on every keystroke — which is exactly
  // what the views downstream do with it.
  const loadedFrom = useMemo<FileOrigin>(
    () => ({ profileOrVaultId: source.profileOrVaultId, relativePath: source.label }),
    [source.profileOrVaultId, source.label],
  );

  return {
    vm,
    content,
    setContent,
    dirty: dirtyNow,
    persisted,
    save,
    reload: read,
    error,
    loading,
    loadedFrom,
  };
}

/**
 * The Files surface's file: a sync profile id and a profile-relative subpath
 * (Story 45.6, FR-179, AD-89).
 *
 * Nothing is composed here. The subpath is the one the listing produced, and
 * Rust re-resolves it through `keeper_paths::resolve` on every call
 * (AD-65) — which is also why a file outside every profile is `unreachable`
 * rather than read through its `absolutePath`: that route would go around the
 * containment check the profile commands exist to enforce.
 */
export function useTextFile({ profileId, subpath }: UseTextFileArgs): UseTextFileResult {
  const source = useMemo<TextFileSource>(() => {
    if (profileId === null) {
      // A rejection rather than a call with `""` for the profile: if
      // `unreachable` ever stopped short-circuiting, this surfaces as a failed
      // read rather than as a command quietly aimed at a profile that does not
      // exist.
      const refuse = async (): Promise<never> => {
        throw new Error(`${subpath} is not inside a synced folder`);
      };
      return {
        label: subpath,
        profileOrVaultId: null,
        read: refuse,
        write: refuse,
        unreachable: {
          notice:
            "This file is not inside a synced folder, so keeper cannot open or save it here. Use Open With to read it.",
          reason: "it is not inside a synced folder.",
        },
      };
    }
    return {
      label: subpath,
      profileOrVaultId: profileId,
      read: () => syncReadText(profileId, subpath),
      write: (content) => syncWriteEntry(profileId, subpath, content),
      unreachable: null,
    };
  }, [profileId, subpath]);
  return useTextBuffer(source);
}
