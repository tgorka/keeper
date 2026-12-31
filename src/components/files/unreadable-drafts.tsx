/**
 * Damaged live drafts (`.json`) and set-aside copies (`.copy`) that keeper holds on this device
 * and cannot read (story 0.9, E00-REQ-17).
 *
 * Keeper never deletes them on its own: the person sees them on the drive's card, under the
 * domain (including for `.copy` files whose name does not point to a file, and after a domain
 * was left), and when opening the affected live file. Each entry offers "Save as is…" (verbatim
 * raw bytes into a chosen folder, keeping the copy inside keeper untouched) and an explicit
 * two-step "Delete".
 */
import { open as openFolder } from "@tauri-apps/plugin-dialog";
import { createContext, type ReactNode, useCallback, useContext, useEffect, useState } from "react";

import { FoldToggle, useFold } from "@/components/layout/list-fold";
import { Button } from "@/components/ui/button";
import { logFailure } from "@/lib/failure";
import {
  filesUnreadableDraftDelete,
  filesUnreadableDraftSave,
  filesUnreadableDrafts,
} from "@/lib/ipc/client";
import type { UnreadableDraftVm } from "@/lib/ipc/gen/UnreadableDraftVm";
import { useCapabilitiesStore } from "@/lib/stores/capabilities";
import { syncErrorMessage } from "@/lib/stores/sync";

export const UNREADABLE_DRAFTS_HEADING = "Words keeper cannot read";
export const UNREADABLE_SAVE_LABEL = "Save as is…";
export const UNREADABLE_DELETE_LABEL = "Delete";
export const UNREADABLE_DELETE_CONFIRM_LABEL = "Delete for good";
export const UNREADABLE_KEEP_LABEL = "Keep it";
export const UNREADABLE_SAVE_FAILED = "keeper could not save that copy.";
export const UNREADABLE_DELETE_FAILED = "keeper could not delete that copy.";
export const UNREADABLE_PICK_TITLE = "Choose a folder to save these words";
export const UNREADABLE_DELETE_QUESTION =
  "Delete these unreadable words from keeper for good? They cannot be brought back unless you saved them first.";
export const UNREADABLE_MAIN_WINDOW_NOTE =
  "Open Sync in keeper's main window to save them as they are or delete them.";

function labelForDraft(draft: UnreadableDraftVm): string {
  if (draft.path !== null) return draft.path;
  if (draft.kind === "copy") return `Copy set aside in ${draft.domain}`;
  return `Live draft in ${draft.domain}`;
}

/**
 * List of damaged `.json` drafts or `.copy` files for a drive card, a domain card, or an open
 * live file's banner. Renders nothing when `drafts` is absent or empty.
 */
export function UnreadableDrafts({
  domain,
  drafts,
  onChanged,
  compact = false,
  readOnlyActions = false,
}: {
  domain: string;
  drafts: readonly UnreadableDraftVm[] | undefined;
  onChanged: () => unknown;
  /** Compact layout for the live file editor banner (omits the redundant file-path heading). */
  compact?: boolean;
  /** True in detached windows that cannot open a folder picker or delete drafts directly. */
  readOnlyActions?: boolean;
}) {
  const items = drafts ?? [];
  const fold = useFold(items, { unfoldToAll: true, foldedTo: 5 });
  const canPickFolder = useCapabilitiesStore((s) => s.capabilities.revealInFileManager);
  const [busyId, setBusyId] = useState<string | null>(null);
  const [confirmDeleteId, setConfirmDeleteId] = useState<string | null>(null);
  const [savedById, setSavedById] = useState<Readonly<Record<string, string>>>({});
  const [errorById, setErrorById] = useState<Readonly<Record<string, string>>>({});

  if (items.length === 0) return null;

  const setItemError = (id: string, message: string | null) => {
    setErrorById((prev) => {
      if (message === null) {
        if (!(id in prev)) return prev;
        const { [id]: _, ...rest } = prev;
        return rest;
      }
      return { ...prev, [id]: message };
    });
  };

  const setItemSaved = (id: string, sentence: string | null) => {
    setSavedById((prev) => {
      if (sentence === null) {
        if (!(id in prev)) return prev;
        const { [id]: _, ...rest } = prev;
        return rest;
      }
      return { ...prev, [id]: sentence };
    });
  };

  const saveDraft = async (draft: UnreadableDraftVm) => {
    setBusyId(draft.id);
    setItemError(draft.id, null);
    try {
      let destination: string | null = null;
      if (canPickFolder) {
        const picked = await openFolder({
          directory: true,
          multiple: false,
          title: UNREADABLE_PICK_TITLE,
        });
        destination = Array.isArray(picked) ? (picked[0] ?? null) : picked;
        if (destination === null) return;
      }
      const saved = await filesUnreadableDraftSave(domain, draft.id, destination);
      setItemSaved(draft.id, saved.sentence);
    } catch (raw) {
      logFailure("files.unreadableDraftSave")(raw);
      setItemError(draft.id, syncErrorMessage(raw, UNREADABLE_SAVE_FAILED));
    } finally {
      setBusyId(null);
    }
  };

  const deleteDraft = async (draft: UnreadableDraftVm) => {
    setBusyId(draft.id);
    setItemError(draft.id, null);
    try {
      await filesUnreadableDraftDelete(domain, draft.id);
      setConfirmDeleteId(null);
      setItemSaved(draft.id, null);
      await onChanged();
    } catch (raw) {
      logFailure("files.unreadableDraftDelete")(raw);
      setItemError(draft.id, syncErrorMessage(raw, UNREADABLE_DELETE_FAILED));
    } finally {
      setBusyId(null);
    }
  };

  const listLabel = `${UNREADABLE_DRAFTS_HEADING}: ${domain}`;

  return (
    <div
      data-slot="unreadable-drafts"
      className={
        compact ? "flex flex-col gap-1.5" : "flex flex-col gap-1.5 border-border border-t pt-2"
      }
    >
      <p className="font-medium text-foreground">{UNREADABLE_DRAFTS_HEADING}</p>
      <ul aria-label={listLabel} className="flex flex-col gap-2">
        {fold.visible.map((draft) => {
          const itemLabel = labelForDraft(draft);
          const isBusy = busyId === draft.id;
          const asking = confirmDeleteId === draft.id;
          const savedSentence = savedById[draft.id] ?? null;
          const errorSentence = errorById[draft.id] ?? null;
          return (
            <li
              key={draft.id}
              data-unreadable-id={draft.id}
              className="flex flex-col gap-1 rounded border border-border bg-muted px-2.5 py-2"
            >
              <div className="flex min-w-0 flex-wrap items-baseline justify-between gap-2">
                <span
                  className={
                    draft.path !== null
                      ? "min-w-0 flex-1 break-all font-mono text-xs text-foreground"
                      : "min-w-0 flex-1 font-medium text-xs text-foreground"
                  }
                >
                  {itemLabel}
                </span>
                <span className="shrink-0 font-mono text-xs text-muted-foreground">
                  {draft.size}
                </span>
              </div>
              <p className="text-xs text-muted-foreground">{draft.sentence}</p>
              {readOnlyActions ? (
                <p className="text-xs text-muted-foreground">{UNREADABLE_MAIN_WINDOW_NOTE}</p>
              ) : asking ? (
                <fieldset
                  aria-label={`${UNREADABLE_DELETE_LABEL}: ${itemLabel}`}
                  className="flex flex-col gap-1.5 pt-1"
                >
                  <p className="text-xs text-foreground">{UNREADABLE_DELETE_QUESTION}</p>
                  <div className="flex flex-wrap gap-2">
                    <Button
                      type="button"
                      variant="destructive"
                      size="sm"
                      className="min-h-11 shrink-0 sm:min-h-0"
                      disabled={isBusy}
                      aria-label={`${UNREADABLE_DELETE_CONFIRM_LABEL}: ${itemLabel}`}
                      onClick={() => void deleteDraft(draft)}
                    >
                      {UNREADABLE_DELETE_CONFIRM_LABEL}
                    </Button>
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      className="min-h-11 shrink-0 sm:min-h-0"
                      disabled={isBusy}
                      aria-label={`${UNREADABLE_KEEP_LABEL}: ${itemLabel}`}
                      onClick={() => setConfirmDeleteId(null)}
                    >
                      {UNREADABLE_KEEP_LABEL}
                    </Button>
                  </div>
                </fieldset>
              ) : (
                <div className="flex flex-wrap gap-2 pt-0.5">
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    className="min-h-11 shrink-0 sm:min-h-0"
                    disabled={isBusy}
                    aria-label={`${UNREADABLE_SAVE_LABEL}: ${itemLabel}`}
                    onClick={() => void saveDraft(draft)}
                  >
                    {UNREADABLE_SAVE_LABEL}
                  </Button>
                  <Button
                    type="button"
                    variant="ghost"
                    size="sm"
                    className="min-h-11 shrink-0 text-destructive sm:min-h-0"
                    disabled={isBusy}
                    aria-label={`${UNREADABLE_DELETE_LABEL}: ${itemLabel}`}
                    onClick={() => {
                      setItemError(draft.id, null);
                      setConfirmDeleteId(draft.id);
                    }}
                  >
                    {UNREADABLE_DELETE_LABEL}
                  </Button>
                </div>
              )}
              {savedSentence !== null ? (
                <p role="status" className="text-xs text-foreground">
                  {savedSentence}
                </p>
              ) : null}
              {errorSentence !== null ? (
                <p role="alert" className="text-xs text-destructive">
                  {errorSentence}
                </p>
              ) : null}
            </li>
          );
        })}
      </ul>
      <FoldToggle rows={items} fold={fold} label={listLabel} />
    </div>
  );
}

const UnreadableDraftBannerHostedContext = createContext(false);

/**
 * Marks a subtree as already hosting an {@link UnreadableDraftBanner} (for example `LeafViewer`'s
 * body around an embedded or standalone Keeperbook page) so nested viewers do not mount a second
 * banner or expose main-window actions in detached windows.
 */
export function UnreadableDraftBannerHost({
  hosted = true,
  children,
}: {
  hosted?: boolean;
  children: ReactNode;
}) {
  return (
    <UnreadableDraftBannerHostedContext value={hosted}>
      {children}
    </UnreadableDraftBannerHostedContext>
  );
}

/**
 * Non-blocking banner shown when a person opens a live file that has one or more damaged `.json`
 * drafts on this device. Checks read-only on open and never overwrites or discards the damaged
 * file; offers "Save as is…" and explicit two-step "Delete" in place. Automatically suppresses
 * itself when rendered inside an {@link UnreadableDraftBannerHost}.
 */
export function UnreadableDraftBanner({
  domain,
  entryId,
  readOnlyActions = false,
}: {
  domain: string;
  entryId: string;
  readOnlyActions?: boolean;
}) {
  const alreadyHosted = useContext(UnreadableDraftBannerHostedContext);
  const [drafts, setDrafts] = useState<UnreadableDraftVm[]>([]);

  const reload = useCallback(async () => {
    try {
      const next = await filesUnreadableDrafts(domain, entryId);
      setDrafts(next);
    } catch (raw) {
      logFailure("files.unreadableDrafts")(raw);
      setDrafts([]);
    }
  }, [domain, entryId]);

  useEffect(() => {
    if (alreadyHosted) {
      setDrafts([]);
      return;
    }
    let alive = true;
    filesUnreadableDrafts(domain, entryId).then(
      (next) => {
        if (alive) setDrafts(next);
      },
      (raw: unknown) => {
        logFailure("files.unreadableDrafts")(raw);
        if (alive) setDrafts([]);
      },
    );
    return () => {
      alive = false;
    };
  }, [alreadyHosted, domain, entryId]);

  if (alreadyHosted || drafts.length === 0) return null;

  return (
    <section
      aria-label={UNREADABLE_DRAFTS_HEADING}
      data-slot="unreadable-draft-banner"
      className="flex shrink-0 flex-col border-border border-b bg-background px-3 py-2 text-sm"
    >
      <UnreadableDrafts
        domain={domain}
        drafts={drafts}
        onChanged={reload}
        compact
        readOnlyActions={readOnlyActions}
      />
    </section>
  );
}
