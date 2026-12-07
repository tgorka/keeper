// Presentation of a drive file's state on this device (story 119.1).
// Rust decides every state; this module only renders it.

import { Cloud, CloudDownload, HardDrive, Pin, PinOff, Tag } from "lucide-react";

import {
  SYNC_CONFLICT_NOTE,
  SYNC_CONFLICT_SENTENCE,
  SYNC_CONFLICT_TITLE,
} from "@/components/sync/conflict-copies";
import { Button } from "@/components/ui/button";
import type { DriveCardVm } from "@/lib/ipc/gen/DriveCardVm";
import type { LocalState } from "@/lib/ipc/gen/LocalState";
import type { NodeMark } from "@/lib/ipc/gen/NodeMark";
import type { PinSource } from "@/lib/ipc/gen/PinSource";
import type { ReleaseMode } from "@/lib/ipc/gen/ReleaseMode";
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
            <span aria-hidden="true" className="rounded bg-muted px-1 text-[10px]">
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

export function DriveCard({
  card,
  busy,
  onReleaseNow,
}: {
  card: DriveCardVm;
  busy: boolean;
  onReleaseNow: () => void;
}) {
  return (
    <section
      aria-label={`${card.drive} on this device`}
      className="flex flex-col gap-1 px-3 text-sm"
    >
      <p>{card.folder ?? "No folder on this device"}</p>
      <p>
        {card.materialized} files on this device · {card.pinned} pinned
      </p>
      <p>{releaseModeLine(card.mode)}</p>
      {card.modeSentence !== null ? <p role="status">{card.modeSentence}</p> : null}
      {card.warning !== null ? <p role="status">{card.warning}</p> : null}
      {card.error !== null ? (
        <p role="alert" className="text-destructive">
          {card.error}
        </p>
      ) : null}
      {card.writeBack !== null ? <WriteBackLines writeBack={card.writeBack} /> : null}
      {card.folder !== null && card.error === null ? (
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
      ) : null}
    </section>
  );
}

/**
 * Write-back in the drive's folder (119.2): a paused folder, the upload in
 * flight, the paths still being written (named, never a failure) and what
 * cannot be sent, each with its sentence; and the conflict copies the drive
 * holds (119.3), in the Sync pane's words. Rust decides every line.
 */
export function WriteBackLines({ writeBack }: { writeBack: WriteBackVm }) {
  const { uploading } = writeBack;
  const percent =
    uploading === null || uploading.total === 0
      ? 100
      : Math.floor((uploading.done * 100) / uploading.total);
  return (
    <>
      {writeBack.warning !== null ? <p role="status">{writeBack.warning}</p> : null}
      {writeBack.error !== null ? (
        <p role="alert" className="text-destructive">
          {writeBack.error}
        </p>
      ) : null}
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
            <li key={`${line.problem}:${line.escaped ?? line.path}`}>
              <span className="font-medium break-all">{line.escaped ?? line.path}</span>
              <span className="block text-muted-foreground">{line.sentence}</span>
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
