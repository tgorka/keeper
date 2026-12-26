/** One line of the agents' sidebar: a conversation, or a project or group it lies in. */
import {
  Archive,
  ChevronDown,
  ChevronRight,
  Circle,
  CircleCheck,
  CircleHelp,
  CircleX,
  Ellipsis,
  Folder,
  FolderOpen,
  Layers2,
  Loader,
  type LucideIcon,
  MessageCircle,
  Moon,
  Pin,
  TriangleAlert,
} from "lucide-react";
import { memo, type ReactNode } from "react";
import { asOf, machineOf, says } from "@/lib/companion-rows";
import { isFresh } from "@/lib/conversation-key";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import type { ThreadState } from "@/lib/ipc/gen/ThreadState";
import { plain } from "@/lib/people/people";
import { cn } from "@/lib/utils";
import { projectTitle, shortAge, type TreeItem, threadItemId, threadTitle } from "./list-state";

/** Each state by a shape of its own; the colour only helps. */
const SIGN: Record<ThreadState, { icon: LucideIcon; ink: string; word: string }> = {
  needs_you: { icon: TriangleAlert, ink: "text-held", word: "Needs you" },
  working: { icon: Loader, ink: "text-bridge-healthy", word: "Working" },
  failed: { icon: CircleX, ink: "text-destructive", word: "Failed" },
  snoozed: { icon: Moon, ink: "text-muted-foreground", word: "Snoozed" },
  idle: { icon: Circle, ink: "text-muted-foreground", word: "Idle" },
  settled: { icon: CircleCheck, ink: "text-muted-foreground", word: "Settled" },
  archived: { icon: Archive, ink: "text-muted-foreground", word: "Archived" },
};

export const STATE_WORD = (state: ThreadState): string => SIGN[state].word;

export function StateSign({
  row,
  className,
}: {
  row: Pick<ThreadRowVm, "state" | "needs">;
  className?: string;
}) {
  const { icon, ink } = SIGN[row.state];
  const Icon = row.state === "needs_you" && row.needs === "question" ? CircleHelp : icon;
  return (
    <Icon
      aria-hidden="true"
      className={cn("size-3.5 shrink-0", row.state === "idle" && "size-2.5 mx-0.5", ink, className)}
    />
  );
}

/**
 * A row's state in words: the companion's, with what the error or the snooze says, and from when it is
 * where its machine does not answer for it.
 */
export const stateWords = (row: ThreadRowVm, now: number): string =>
  [plain(says(row, now) ?? STATE_WORD(row.state)), asOf(row, now)].filter(Boolean).join(", ");

export const ROW =
  "flex w-full min-w-0 shrink-0 items-center gap-2.5 rounded-sm px-2.5 text-left text-sm outline-none hover:bg-secondary focus-visible:inset-ring-2 focus-visible:inset-ring-ring disabled:opacity-50 [&_svg]:shrink-0";

/** Every line the arrow keys go through carries it, by the id the list knows it by. */
export const ITEM = "data-item";

const INDENT = ["", "", "pl-7", "pl-12"] as const;

interface HeadProps {
  item: Extract<TreeItem, { kind: "project" | "group" }>;
  cursor: boolean;
  onToggle(id: string, open: boolean): void;
}

export const HeadRow = memo(function HeadRow({ item, cursor, onToggle }: HeadProps) {
  const { id, kind, level, title, count, open } = item;
  const Fold = open ? ChevronDown : ChevronRight;
  const Icon = kind === "group" ? Layers2 : open ? FolderOpen : Folder;
  return (
    <button
      type="button"
      role="treeitem"
      aria-level={level}
      aria-expanded={open}
      aria-label={`${title}, ${count.toLocaleString()} ${count === 1 ? "conversation" : "conversations"}`}
      data-item={id}
      tabIndex={cursor ? 0 : -1}
      className={cn(ROW, "h-8 font-medium", INDENT[level])}
      onClick={() => onToggle(id, !open)}
    >
      <Fold aria-hidden="true" className="size-4 text-muted-foreground" />
      <Icon aria-hidden="true" className="size-4 text-muted-foreground" />
      <bdi className="min-w-0 flex-1 truncate">{title}</bdi>
      <span aria-hidden="true" className="font-mono text-xs tabular-nums">
        {count.toLocaleString()}
      </span>
    </button>
  );
});

interface ThreadProps {
  row: ThreadRowVm;
  now: number;
  level?: number;
  cursor: boolean;
  /** It is the one in the view. */
  current: boolean;
  /** Its state, and its project where the list is not one of projects, under the title. */
  told?: boolean;
  /** Its own list says that it is pinned, and the sign stands at the end. */
  pinned?: boolean;
  onOpen(row: ThreadRowVm, byKey: boolean): void;
  onMore(row: ThreadRowVm): void;
}

export const ThreadRow = memo(function ThreadRow(props: ThreadProps) {
  const { row, now, level = 1, cursor, current, told, pinned, onOpen, onMore } = props;
  const title = threadTitle(row);
  const words = stateWords(row, now);
  const machine = machineOf(row);
  const where = [
    machine,
    projectTitle(row.project),
    row.group === null ? null : plain(row.group.name),
  ]
    .filter(Boolean)
    .join(" · ");
  const age = shortAge(row.updatedAtMs, now);
  const fresh = isFresh(row);
  // What was so is not shown as going on.
  const quiet =
    !fresh || row.state === "idle" || row.state === "settled" || row.state === "archived";
  const sign = <StateSign row={row} className={fresh ? undefined : "text-muted-foreground"} />;
  let lead: ReactNode = sign;
  if (pinned) lead = <Pin aria-hidden="true" className="size-4" />;
  else if (current && row.state === "idle") {
    lead = <MessageCircle aria-hidden="true" className="size-4 text-primary" />;
  }
  return (
    <div role="none" className="group/row relative flex min-w-0 shrink-0">
      <button
        type="button"
        role="treeitem"
        aria-level={level}
        aria-current={current ? "true" : undefined}
        aria-label={[title, words, told ? where : machine, row.tags.map(plain).join(", "), age]
          .filter(Boolean)
          .join(", ")}
        aria-keyshortcuts="Shift+F10"
        title={[title, words, machine].filter(Boolean).join("\n")}
        data-item={threadItemId(row)}
        data-thread={row.id}
        tabIndex={cursor ? 0 : -1}
        className={cn(
          ROW,
          told ? "min-h-11 py-1.5" : "h-8",
          !fresh && "text-muted-foreground",
          INDENT[level],
          current &&
            "bg-secondary font-semibold shadow-[inset_2px_0_var(--primary)] focus-visible:shadow-none",
        )}
        // A press on it goes into the conversation; a key opens it and stays in the list.
        onClick={(event) => onOpen(row, event.detail === 0)}
        onContextMenu={(event) => {
          event.preventDefault();
          onMore(row);
        }}
      >
        {lead}
        <span className="flex min-w-0 flex-1 flex-col">
          <bdi className="truncate">{title}</bdi>
          {told && (
            <span className="truncate font-normal text-muted-foreground text-xs">
              <bdi className={quiet ? undefined : SIGN[row.state].ink}>{words}</bdi>
              {" · "}
              <bdi>{where}</bdi>
            </span>
          )}
        </span>
        <span
          className={cn(
            "flex items-center gap-1.5 group-focus-within/row:invisible group-hover/row:invisible",
            current && "invisible",
          )}
        >
          {!told && machine !== null && (
            <bdi className="max-w-16 truncate font-normal text-meta text-muted-foreground">
              {machine}
            </bdi>
          )}
          {pinned ? (
            !quiet && sign
          ) : (
            <span className="font-mono font-normal text-meta text-muted-foreground tabular-nums">
              {age}
            </span>
          )}
        </span>
      </button>
      {/* For the pointer: on the keyboard the row's own menu key does it. */}
      <button
        type="button"
        tabIndex={-1}
        // A tree holds lines alone.
        aria-hidden="true"
        data-more=""
        title="More"
        className={cn(
          "absolute top-1/2 right-1 flex size-6 -translate-y-1/2 items-center justify-center rounded-sm bg-secondary text-muted-foreground opacity-0 hover:text-foreground focus-visible:opacity-100 group-focus-within/row:opacity-100 group-hover/row:opacity-100",
          current && "opacity-100",
        )}
        onClick={() => onMore(row)}
      >
        <Ellipsis aria-hidden="true" className="size-4" />
      </button>
    </div>
  );
});
