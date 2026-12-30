// Presentation of a drive file's state on this device (story 119.1).
// Rust decides every state; this module only renders it.

import { ChevronRight, Cloud, CloudDownload, HardDrive, Pin, PinOff, Tag } from "lucide-react";
import { useState } from "react";

import { HeldFiles } from "@/components/files/held-files";
import { UnreadableDrafts } from "@/components/files/unreadable-drafts";
import {
  SYNC_CONFLICT_NOTE,
  SYNC_CONFLICT_SENTENCE,
  SYNC_CONFLICT_TITLE,
} from "@/components/sync/conflict-copies";
import { Button } from "@/components/ui/button";
import { sayFailure } from "@/lib/failure";
import { filesRemoveDeletedHere } from "@/lib/ipc/client";
import type { DriveCardVm } from "@/lib/ipc/gen/DriveCardVm";
import type { LocalState } from "@/lib/ipc/gen/LocalState";
import type { NodeMark } from "@/lib/ipc/gen/NodeMark";
import type { PinSource } from "@/lib/ipc/gen/PinSource";
import type { ReleaseMode } from "@/lib/ipc/gen/ReleaseMode";
import type { WriteBackProblem } from "@/lib/ipc/gen/WriteBackProblem";
import type { WriteBackVm } from "@/lib/ipc/gen/WriteBackVm";

export const LOCAL_VIRTUAL_TEXT = "Not on this device";
export const LOCAL_VIRTUAL_SENTENCE =
  "Only listed here. keeper downloads it when you open it, pin it or choose Download.";
export const LOCAL_MATERIALIZED_TEXT = "On this device";
export const LOCAL_PINNED_TEXT = "Pinned";
export const LOCAL_IN_PINNED_FOLDER_TEXT = "In a pinned folder";
export const LOCAL_PIN_RULE_TEXT = "Kept by a pin rule";
export const LOCAL_ARRIVING_TEXT = "Still arriving";
export const RELEASE_NOW_LABEL = "Release now";
export const PIN_LABEL = "Pin";
export const UNPIN_LABEL = "Unpin";
export const DOWNLOAD_LABEL = "Download";
export const RELEASE_LABEL = "Release";
export const WRITE_BACK_SETTLING_LABEL = "Still being written";
export const WRITE_BACK_PROBLEMS_LABEL = "Not sent from this folder";
export const REMOVE_DELETED_HERE_LABEL = "Remove it here";
export const REMOVE_DELETED_HERE_FAILED = "Could not remove this file here.";

/**
 * What a row says of its bytes here. A folder holds none, so it says only
 * what pins it and whether something under it is still arriving.
 */
export function localStateText(local: LocalState, folder = false): string {
  const parts: string[] = [];

  switch (folder ? "folder" : local.state.kind) {
    case "folder":
      break;
    case "virtual":
      parts.push(LOCAL_VIRTUAL_TEXT);
      break;
    case "materializing": {
      const state = local.state as { kind: "materializing"; done: number; total: number };
      const pct = state.total > 0 ? Math.floor((state.done * 100) / state.total) : 0;
      parts.push(`Downloading ${pct}%`);
      break;
    }
    case "materialized":
      parts.push(LOCAL_MATERIALIZED_TEXT);
      break;
  }

  switch (local.pinned) {
    case "entry":
      parts.push(LOCAL_PINNED_TEXT);
      break;
    case "folder":
      parts.push(LOCAL_IN_PINNED_FOLDER_TEXT);
      break;
    case "rule":
      parts.push(LOCAL_PIN_RULE_TEXT);
      break;
    case "none":
      break;
  }

  if (local.arriving) {
    parts.push(LOCAL_ARRIVING_TEXT);
  }

  return parts.join(" · ");
}

export function LocalStateMark({ local, folder = false }: { local: LocalState; folder?: boolean }) {
  const isVirtual = !folder && local.state.kind === "virtual";

  return (
    <span
      data-testid="local-state"
      className="flex items-center gap-1 text-xs text-muted-foreground"
      title={isVirtual ? LOCAL_VIRTUAL_SENTENCE : undefined}
    >
      {folder ? (
        <Pin className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
      ) : local.state.kind === "virtual" ? (
        <Cloud className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
      ) : local.state.kind === "materializing" ? (
        <CloudDownload className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
      ) : (
        <HardDrive className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
      )}
      <span>{localStateText(local, folder)}</span>
      {isVirtual ? <span className="sr-only">{LOCAL_VIRTUAL_SENTENCE}</span> : null}
      {local.state.kind === "materializing" ? (
        <progress
          className="h-1.5 w-16"
          value={local.state.done}
          max={local.state.total}
          aria-label="Download progress"
        />
      ) : null}
    </span>
  );
}

function nodeLinkText(node: NodeMark): string {
  const base =
    node.lifecycle === "archived"
      ? `Linked to ${node.title} (archived)`
      : node.lifecycle === "merged"
        ? `Linked to ${node.title} (merged)`
        : `Linked to ${node.title}`;
  return node.titleGenerated ? `${base} (generated title)` : base;
}

export function EntryTags({ node, tags }: { node: NodeMark | null; tags: string[] }) {
  if (node === null && tags.length === 0) {
    return null;
  }

  return (
    <span data-testid="entry-tags" className="flex flex-wrap items-center gap-1 text-xs">
      {node !== null ? (
        <span className="inline-flex items-center gap-1 text-muted-foreground">
          <Tag className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
          <span className="sr-only">{nodeLinkText(node)}</span>
          {node.titleGenerated ? (
            <span aria-hidden="true" className="rounded bg-muted px-1 text-meta">
              generated
            </span>
          ) : null}
        </span>
      ) : null}
      {tags.map((tag) => (
        <span key={tag} className="rounded bg-muted px-1">
          {tag}
        </span>
      ))}
    </span>
  );
}

export function PinButton({
  pinned,
  busy,
  onPin,
  onUnpin,
}: {
  pinned: PinSource;
  busy: boolean;
  onPin: () => void;
  onUnpin: () => void;
}) {
  if (pinned === "folder" || pinned === "rule") {
    return null;
  }

  if (pinned === "entry") {
    return (
      <Button
        type="button"
        variant="ghost"
        size="sm"
        className="min-h-11"
        disabled={busy}
        onClick={onUnpin}
      >
        <PinOff className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
        {UNPIN_LABEL}
      </Button>
    );
  }

  return (
    <Button
      type="button"
      variant="ghost"
      size="sm"
      className="min-h-11"
      disabled={busy}
      onClick={onPin}
    >
      <Pin className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
      {PIN_LABEL}
    </Button>
  );
}

export function FileActions({
  local,
  busy,
  onDownload,
  onRelease,
}: {
  local: LocalState;
  busy: boolean;
  onDownload: () => void;
  onRelease: () => void;
}) {
  if (local.state.kind === "virtual") {
    return (
      <Button
        type="button"
        variant="ghost"
        size="sm"
        className="min-h-11"
        disabled={busy}
        onClick={onDownload}
      >
        {DOWNLOAD_LABEL}
      </Button>
    );
  }

  if (local.state.kind === "materialized" && local.pinned === "none") {
    return (
      <Button
        type="button"
        variant="ghost"
        size="sm"
        className="min-h-11"
        disabled={busy}
        onClick={onRelease}
      >
        {RELEASE_LABEL}
      </Button>
    );
  }

  return null;
}

function releaseModeLine(mode: ReleaseMode | null): string {
  if (mode === null) {
    return "Release: automatic";
  }
  switch (mode.mode) {
    case "off":
      return "Release: off";
    case "manual":
      return "Release: only when you ask";
    case "scheduled":
      return `Release: daily at ${mode.slot}`;
  }
}

/** The saves that wait to be sent, and go by themselves (`WriteBackProblem::waits`). */
const WAITS: ReadonlySet<WriteBackProblem> = new Set([
  "waitingForNetwork",
  "changedWhileUploading",
  "afterASave",
]);

/** What keeper goes on with by itself: it is listed, and asks nothing of the person. */
const GOES_ON: ReadonlySet<WriteBackProblem> = new Set([...WAITS, "movedAsNew"]);

/** How many files of the drive's folder wait to be sent, and for what, each reason once. */
export function waitsToGo(writeBack: WriteBackVm | null): { count: number; why: string[] } {
  const waiting = (writeBack?.problems ?? []).filter(({ problem }) => WAITS.has(problem));
  return {
    count: new Set(waiting.map(({ escaped, path }) => escaped ?? path)).size,
    why: [...new Set(waiting.map(({ sentence }) => sentence))],
  };
}

/** How many files of the drive's folder wait for the person: what the folded card says of them. */
export function needsAttention(writeBack: WriteBackVm | null): number {
  if (writeBack === null) return 0;
  const { problems, conflicts } = writeBack;
  return problems.filter(({ problem }) => !GOES_ON.has(problem)).length + conflicts.length;
}

const onNothing = () => {};

/**
 * The drive on this device. `folded` (a phone) keeps it to one line above the files, which counts what
 * waits to be sent and what needs the person. Why something waits is said above it for as long as it does,
 * and so is in full what is wrong with the drive or its folder as a whole.
 */
export function DriveCard({
  card,
  busy,
  folded = false,
  onReleaseNow,
  onChanged = onNothing,
}: {
  card: DriveCardVm;
  busy: boolean;
  folded?: boolean;
  onReleaseNow: () => void;
  onChanged?: () => unknown;
}) {
  const label = `${card.drive} on this device`;
  const count = `${card.materialized} files on this device · ${card.pinned} pinned`;
  const held = (
    <HeldFiles
      domain={card.domain}
      drive={card.drive}
      held={card.held}
      onChanged={onChanged}
      showLooking={!folded}
    />
  );
  const unreadable = (
    <UnreadableDrafts domain={card.domain} drafts={card.unreadableDrafts} onChanged={onChanged} />
  );
  const faults = (
    <>
      {card.warning !== null ? <p role="status">{card.warning}</p> : null}
      {card.error !== null ? (
        <p role="alert" className="text-destructive">
          {card.error}
        </p>
      ) : null}
    </>
  );
  const release =
    card.folder !== null && card.error === null ? (
      <Button
        type="button"
        variant="outline"
        size="sm"
        className="min-h-11"
        disabled={busy}
        onClick={onReleaseNow}
      >
        {RELEASE_NOW_LABEL}
      </Button>
    ) : null;

  if (folded) {
    const heldWaiting =
      (card.held?.toCheck ?? 0) +
      (card.held?.coming ?? 0) +
      (card.held?.missing ?? 0) +
      (card.held?.unread ?? 0);
    const wrong =
      needsAttention(card.writeBack) + heldWaiting + (card.unreadableDrafts?.length ?? 0);
    const waiting = waitsToGo(card.writeBack);
    return (
      <section aria-label={label} className="flex flex-col gap-1 px-3 text-sm">
        {faults}
        {card.modeSentence !== null ? <p role="status">{card.modeSentence}</p> : null}
        {card.writeBack !== null ? <FolderFaults writeBack={card.writeBack} /> : null}
        {waiting.why.map((why) => (
          <p key={why} role="status" className="text-muted-foreground">
            {why}
          </p>
        ))}
        {card.held?.looking ? <p role="status">{card.held.looking}</p> : null}
        <details className="group">
          <summary className="flex min-h-11 cursor-pointer list-none items-center gap-2 text-muted-foreground outline-none focus-visible:ring-2 focus-visible:ring-ring [&::-webkit-details-marker]:hidden">
            <ChevronRight
              aria-hidden="true"
              className="size-4 shrink-0 transition-transform group-open:rotate-90 motion-reduce:transition-none"
            />
            <span className="min-w-0 flex-1">{count}</span>
            {waiting.count > 0 ? <span className="shrink-0">{waiting.count} waiting</span> : null}
            {wrong > 0 ? (
              <span className="shrink-0 font-medium text-destructive">
                {wrong} {wrong === 1 ? "needs" : "need"} attention
              </span>
            ) : null}
          </summary>
          <div className="flex flex-col gap-1 pb-2">
            <p>{card.folder ?? "No folder on this device"}</p>
            <p>{releaseModeLine(card.mode)}</p>
            {card.writeBack !== null ? (
              <FolderFiles writeBack={card.writeBack} onChanged={onChanged} />
            ) : null}
            {held}
            {unreadable}
            {release}
          </div>
        </details>
      </section>
    );
  }
  return (
    <section aria-label={label} className="flex flex-col gap-1 px-3 text-sm">
      <p>{card.folder ?? "No folder on this device"}</p>
      <p>{count}</p>
      <p>{releaseModeLine(card.mode)}</p>
      {card.modeSentence !== null ? <p role="status">{card.modeSentence}</p> : null}
      {faults}
      {card.writeBack !== null ? (
        <WriteBackLines writeBack={card.writeBack} onChanged={onChanged} />
      ) : null}
      {held}
      {unreadable}
      {release}
    </section>
  );
}

/**
 * Write-back in the drive's folder (119.2): a paused folder, the upload in
 * flight, the paths still being written (named, never a failure) and what
 * cannot be sent, each with its sentence; and the conflict copies the drive
 * holds (119.3), in the Sync pane's words. Rust decides every line.
 */
export function WriteBackLines({
  writeBack,
  onChanged = onNothing,
}: {
  writeBack: WriteBackVm;
  onChanged?: () => unknown;
}) {
  return (
    <>
      <FolderFaults writeBack={writeBack} />
      <FolderFiles writeBack={writeBack} onChanged={onChanged} />
    </>
  );
}

/** What is wrong with the folder as a whole: nothing in it is sent. */
function FolderFaults({ writeBack }: { writeBack: WriteBackVm }) {
  return (
    <>
      {writeBack.warning !== null ? <p role="status">{writeBack.warning}</p> : null}
      {writeBack.error !== null ? (
        <p role="alert" className="text-destructive">
          {writeBack.error}
        </p>
      ) : null}
    </>
  );
}

function FolderFiles({
  writeBack,
  onChanged = onNothing,
}: {
  writeBack: WriteBackVm;
  onChanged?: () => unknown;
}) {
  const [removing, setRemoving] = useState<string | null>(null);
  const { uploading } = writeBack;
  const percent =
    uploading === null || uploading.total === 0
      ? 100
      : Math.floor((uploading.done * 100) / uploading.total);
  return (
    <>
      {uploading !== null ? (
        <p role="status">
          {uploading.sentence} {uploading.path}: {percent}%
        </p>
      ) : null}
      {writeBack.settling.length > 0 ? (
        <div className="text-muted-foreground">
          <p>{WRITE_BACK_SETTLING_LABEL}</p>
          <ul aria-label={WRITE_BACK_SETTLING_LABEL}>
            {writeBack.settling.map((path) => (
              <li key={path} className="break-all">
                {path}
              </li>
            ))}
          </ul>
        </div>
      ) : null}
      {writeBack.problems.length > 0 ? (
        <ul aria-label={WRITE_BACK_PROBLEMS_LABEL} className="flex flex-col gap-1">
          {writeBack.problems.map((line) => (
            <li
              key={`${line.problem}:${line.escaped ?? line.path}`}
              className="flex min-w-0 flex-wrap items-start justify-between gap-x-3 gap-y-1"
            >
              <div className="min-w-48 flex-1">
                <span className="font-medium break-all">{line.escaped ?? line.path}</span>
                <span className="block text-muted-foreground">{line.sentence}</span>
              </div>
              {line.problem === "openUnknown" ? (
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  className="shrink-0"
                  disabled={removing === line.path}
                  aria-label={`${REMOVE_DELETED_HERE_LABEL}: ${line.escaped ?? line.path}`}
                  onClick={() => {
                    setRemoving(line.path);
                    void filesRemoveDeletedHere(writeBack.domain, writeBack.drive, line.path)
                      .then(() => onChanged())
                      .catch(sayFailure("files.removeDeletedHere", REMOVE_DELETED_HERE_FAILED))
                      .finally(() => setRemoving((cur) => (cur === line.path ? null : cur)));
                  }}
                >
                  {REMOVE_DELETED_HERE_LABEL}
                </Button>
              ) : null}
            </li>
          ))}
        </ul>
      ) : null}
      {writeBack.conflicts.length > 0 ? (
        // Both versions survive, so the sentence takes the destructive colour
        // as the Sync pane's outcome line does; it is a status, never an
        // alert and never a dialog: nothing waits on it.
        <div className="flex flex-col gap-1">
          <p className="font-medium">{SYNC_CONFLICT_TITLE}</p>
          <p role="status" className="text-destructive">
            {SYNC_CONFLICT_SENTENCE}
          </p>
          <ul aria-label={`${SYNC_CONFLICT_TITLE}: ${writeBack.drive}`}>
            {writeBack.conflicts.map((path) => (
              <li key={path} className="break-all font-mono">
                {path}
              </li>
            ))}
          </ul>
          <p className="text-muted-foreground">{SYNC_CONFLICT_NOTE}</p>
        </div>
      ) : null}
    </>
  );
}
