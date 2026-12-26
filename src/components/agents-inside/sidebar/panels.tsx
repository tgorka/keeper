/** What takes the tree's place in the sidebar: a list, or everything about one conversation. */
import {
  Archive,
  ArrowLeft,
  Bookmark,
  CircleCheck,
  CornerUpLeft,
  Download,
  FileText,
  type LucideIcon,
  Map as MapIcon,
  Maximize2,
  Monitor,
  Moon,
  Pin,
  SquareArrowOutUpRight,
  Waves,
  Workflow,
} from "lucide-react";
import { type ReactNode, useEffect, useRef, useState } from "react";
import { Button } from "@/components/ui/button";
import { machineOf, machineSays, othersSay } from "@/lib/companion-rows";
import { conversationKey, isNamed, targetOf } from "@/lib/conversation-key";
import { logFailure } from "@/lib/failure";
import type { CompanionWorkflowsVm } from "@/lib/ipc/gen/CompanionWorkflowsVm";
import type { OrganizeChange } from "@/lib/ipc/gen/OrganizeChange";
import type { ThreadRowVm } from "@/lib/ipc/gen/ThreadRowVm";
import type { ThreadState } from "@/lib/ipc/gen/ThreadState";
import { viewLink } from "@/lib/links/keeper-link";
import { openKeeperLink } from "@/lib/links/open-link";
import { plain } from "@/lib/people/people";
import {
  readSavedConversationNodes,
  resolveSavedNode,
  type SavedNodeResolution,
} from "@/lib/places/companion-saved";
import { ONE_AT_A_TIME, saveConversation, useCompanion } from "@/lib/stores/companion";
import { type CompanionWhere, PLACE_WORDS, useOtherPlaces } from "@/lib/stores/companion-inside";
import {
  clearPinnedConversation,
  pinConversation,
  usePinnedCompanion,
} from "@/lib/stores/pinned-companion";
import { cn } from "@/lib/utils";
import { attempt, open, organize } from "./acts";
import {
  closePanel,
  projectTitle,
  snoozeChoices,
  tagsIn,
  threadTitle,
  toggleState,
  toggleTag,
  useList,
} from "./list-state";
import { ROW, STATE_WORD, StateSign, stateWords } from "./row";

export function PanelHead({ title, count }: { title: string; count?: number | null }) {
  return (
    <button
      type="button"
      data-item="back"
      data-panel-head=""
      className={cn(ROW, "my-1 h-8 font-semibold")}
      onClick={closePanel}
    >
      <ArrowLeft aria-hidden="true" className="size-4 text-muted-foreground" />
      <span className="sr-only">Back from </span>
      <bdi className="min-w-0 flex-1 truncate">{title}</bdi>
      {count != null && (
        <span className="font-mono font-normal text-xs tabular-nums">{count.toLocaleString()}</span>
      )}
    </button>
  );
}

export const Say = ({ children, alert }: { children: ReactNode; alert?: boolean }) => (
  <p
    role={alert ? "alert" : undefined}
    className={cn(
      "px-2.5 py-1.5 text-xs [overflow-wrap:anywhere] [unicode-bidi:plaintext]",
      alert ? "text-destructive" : "text-muted-foreground",
    )}
  >
    {children}
  </p>
);

function Act({
  id,
  icon: Icon,
  label,
  off,
  onPress,
}: {
  id: string;
  icon: LucideIcon;
  label: string;
  off?: boolean;
  onPress(): void;
}) {
  return (
    <button
      type="button"
      data-item={`act:${id}`}
      aria-disabled={off || undefined}
      title={off ? ONE_AT_A_TIME : undefined}
      className={cn(ROW, "h-8 aria-disabled:opacity-50")}
      onClick={() => {
        if (!off) onPress();
      }}
    >
      <Icon aria-hidden="true" className="size-4 text-muted-foreground" />
      <span className="min-w-0 truncate">{label}</span>
    </button>
  );
}

const ELSEWHERE: Record<CompanionWhere, LucideIcon> = {
  stone: Waves,
  here: Maximize2,
  window: SquareArrowOutUpRight,
};

const Label = ({ children }: { children: ReactNode }) => (
  <h4 className="px-2.5 pt-3 pb-1 font-medium text-meta text-muted-foreground uppercase tracking-[0.08em]">
    {children}
  </h4>
);

/** Where the saved file of `row` stands on the map, looked up once its details are open. */
function useSavedNode(row: ThreadRowVm): SavedNodeResolution | null {
  const [found, setFound] = useState<SavedNodeResolution | null>(null);
  const latest = useRef(row);
  latest.current = row;
  const { saved } = row;
  const id = conversationKey(row);
  // By what it is saved as: the companion answers with new rows many times a minute.
  // biome-ignore lint/correctness/useExhaustiveDependencies: another conversation is another look.
  useEffect(() => {
    setFound(null);
    if (saved === null) return;
    let live = true;
    const one = latest.current;
    readSavedConversationNodes([one]).then((index) => {
      if (live) setFound(resolveSavedNode(one, index));
    }, logFailure("companion.sidebar.saved"));
    return () => {
      live = false;
    };
  }, [id, saved]);
  return found;
}

const NOT_HERE = "The saved file is not on this device.";
export const openSaved = (link: string) =>
  attempt(
    "companion.sidebar.file",
    async () => ((await openKeeperLink(link)) ? null : NOT_HERE),
    NOT_HERE,
  );

/** All of one conversation that keeper may do. What the agent asks for is answered there alone. */
export function ThreadDetails({
  row,
  now,
  live,
}: {
  row: ThreadRowVm;
  now: number;
  /** The companion answers: only then can anything be changed in it. */
  live: boolean;
}) {
  const { here } = row.machine;
  const machine = machineOf(row);
  // Another machine's conversation opens in keeper, on the stone or in the whole window.
  const others = useOtherPlaces().filter((one) => here || one !== "window");
  const pinned = usePinnedCompanion((s) => s.pinned);
  const off = useCompanion((s) => s.acting.includes(conversationKey(row)));
  const saves = useCompanion((s) => s.status?.history !== "not_chosen");
  const node = useSavedNode(row);
  const quick = here && pinned !== null && isNamed(row, pinned);
  const title = threadTitle(row);
  const change = (id: OrganizeChange, until?: number) => {
    void organize(row, id, until).then((done) => {
      // It left the list it was opened from.
      if (done && ["settle", "archive", "unarchive", "unsettle"].includes(id)) closePanel();
    });
  };
  const act = (id: string, icon: LucideIcon, label: string, onPress: () => void) => (
    <Act key={id} id={id} icon={icon} label={label} off={off} onPress={onPress} />
  );
  const facts = [
    ["Machine", machine],
    ["Project", projectTitle(row.project)],
    ["Group", row.group === null ? null : plain(row.group.name)],
    ["Tags", row.tags.map(plain).join(", ") || null],
    ["Model", row.model === null ? null : plain(row.model)],
  ].flatMap(([name, value]) => (value ? [{ name, value }] : []));
  const archived = row.state === "archived";
  return (
    <section aria-label={title}>
      <PanelHead title={title} />
      <p className="flex items-center gap-2 px-2.5 py-1 text-sm">
        <StateSign row={row} />
        <span className="min-w-0 [overflow-wrap:anywhere] [unicode-bidi:plaintext]">
          {stateWords(row, now)}
        </span>
      </p>
      <dl className="grid grid-cols-[auto_1fr] gap-x-3 gap-y-1 px-2.5 py-1 text-xs">
        {facts.map(({ name, value }) => (
          <div key={name} className="contents">
            <dt className="text-muted-foreground">{name}</dt>
            <dd className="min-w-0 truncate">
              <bdi>{value}</bdi>
            </dd>
          </div>
        ))}
      </dl>
      <Label>Open</Label>
      {live && (
        <>
          <Act
            id="open"
            icon={CornerUpLeft}
            label="Open conversation"
            onPress={() => open(targetOf(row))}
          />
          {others.map((other) => (
            <Act
              key={other}
              id={`elsewhere-${other}`}
              icon={ELSEWHERE[other]}
              label={PLACE_WORDS[other]}
              onPress={() => open(targetOf(row), { where: other })}
            />
          ))}
        </>
      )}
      {row.saved !== null && (
        <Act
          id="file"
          icon={FileText}
          label="Open saved file"
          onPress={() => void openSaved(row.saved ?? "")}
        />
      )}
      {node?.kind === "node" && (
        <Act
          id="node"
          icon={MapIcon}
          label="Show on map"
          onPress={() => void openSaved(viewLink("journey", node.link))}
        />
      )}
      {!live && row.saved === null && <Say>T3 Code does not answer, so nothing opens now.</Say>}
      {machine !== null && (
        <Say>
          This conversation is on {machine}. keeper shows and opens it; pin, snooze, settle or
          archive it in T3 Code there.
        </Say>
      )}
      {live && here && (
        <>
          <Label>Organise</Label>
          {!archived &&
            (row.pinned
              ? act("unpin", Pin, "Unpin", () => change("unpin"))
              : act("pin", Pin, "Pin", () => change("pin")))}
          {!archived &&
            (quick
              ? act("quick", Bookmark, "Remove quick open", () => {
                  void attempt(
                    "companion.sidebar.quick",
                    async () => {
                      await clearPinnedConversation();
                      return null;
                    },
                    "Could not remove the pinned conversation.",
                  );
                })
              : act("quick", Bookmark, "Pin for quick open", () => {
                  void attempt(
                    "companion.sidebar.quick",
                    async () => {
                      const environmentId = row.project.key.split("/")[0]?.trim() || null;
                      await pinConversation({ label: title, threadId: row.id, environmentId });
                      return null;
                    },
                    "Could not pin that conversation.",
                  );
                }))}
          {!archived &&
            row.state !== "settled" &&
            (row.snoozedUntilMs !== null && row.snoozedUntilMs > now
              ? act("unsnooze", Moon, "Stop snoozing", () => change("unsnooze"))
              : snoozeChoices(now).map(({ id, label, untilMs }) =>
                  act(`snooze-${id}`, Moon, label, () => change("snooze", untilMs)),
                ))}
          {!archived &&
            (row.state === "settled"
              ? act("unsettle", CornerUpLeft, "Reopen", () => change("unsettle"))
              : act("settle", CircleCheck, "Settle", () => change("settle")))}
          {archived
            ? act("unarchive", CornerUpLeft, "Restore", () => change("unarchive"))
            : act("archive", Archive, "Archive", () => change("archive"))}
          {saves &&
            row.saved === null &&
            act("save", Download, "Save file", () => {
              void attempt(
                "companion.sidebar.save",
                () => saveConversation(row),
                "The file was not saved.",
              );
            })}
        </>
      )}
    </section>
  );
}

const FILTERS: readonly ThreadState[] = [
  "needs_you",
  "working",
  "failed",
  "snoozed",
  "idle",
  "settled",
  "archived",
];

const Chip = ({ on, label, onPress }: { on: boolean; label: string; onPress(): void }) => (
  <button
    type="button"
    aria-pressed={on}
    data-item={`chip:${label}`}
    className="max-w-full truncate rounded-sm border border-border px-2 py-1 text-xs outline-none hover:bg-secondary focus-visible:inset-ring-2 focus-visible:inset-ring-ring aria-pressed:border-primary aria-pressed:bg-secondary aria-pressed:font-semibold"
    onClick={onPress}
  >
    <bdi>{label}</bdi>
  </button>
);

export function Filters({ rows }: { rows: readonly ThreadRowVm[] }) {
  const states = useList((s) => s.states);
  const tags = useList((s) => s.tags);
  const known = tagsIn(rows);
  return (
    <section aria-label="Filter conversations">
      <PanelHead title="Filter conversations" />
      <Label>State</Label>
      <div className="flex flex-wrap gap-1.5 px-2.5 py-1">
        {FILTERS.map((state) => (
          <Chip
            key={state}
            on={states.includes(state)}
            label={STATE_WORD(state)}
            onPress={() => toggleState(state)}
          />
        ))}
      </div>
      {known.length > 0 && (
        <>
          <Label>Tags</Label>
          <div className="flex flex-wrap gap-1.5 px-2.5 py-1">
            {known.map((tag) => (
              <Chip
                key={tag}
                on={tags.includes(tag)}
                label={plain(tag)}
                onPress={() => toggleTag(tag)}
              />
            ))}
          </div>
        </>
      )}
      <div className="px-2.5 pt-3">
        <Button type="button" size="sm" onClick={closePanel}>
          Show conversations
        </Button>
      </div>
    </section>
  );
}

const activeWords = (count: number | null) =>
  count === null ? null : `${count.toLocaleString()} active`;

export function Machines({ now }: { now: number }) {
  const status = useCompanion((s) => s.status);
  const pinned = usePinnedCompanion((s) => s.pinned);
  const page = useCompanion((s) => s.active);
  const here = page?.environmentId ?? null;
  // How many are on each is known once every row was read.
  const whole = page !== null && page.rows.length >= page.counts.active;
  const active = (of: (row: ThreadRowVm) => boolean) =>
    page !== null && whole ? page.rows.filter(of).length : null;
  const left = page === null ? null : othersSay(page);
  const elsewhere =
    pinned !== null &&
    pinned.environmentId !== null &&
    here !== null &&
    pinned.environmentId !== here;
  return (
    <section aria-label="Machines">
      <PanelHead title="Machines" />
      <div className="flex items-start gap-2.5 px-2.5 py-1.5 text-sm">
        <Monitor aria-hidden="true" className="mt-0.5 size-4 shrink-0 text-muted-foreground" />
        <div className="min-w-0">
          <p className="font-medium">This device</p>
          <p className="text-muted-foreground text-xs">
            {[
              status?.connected
                ? `T3 Code ${plain(status.version ?? "")}`.trim()
                : "T3 Code does not answer",
              activeWords(active(({ machine }) => machine.here)),
            ]
              .filter(Boolean)
              .join(" · ")}
          </p>
        </div>
      </div>
      {page?.machines.map((machine) => (
        <div
          key={machine.environmentId}
          className="flex items-start gap-2.5 px-2.5 py-1.5 text-sm"
          data-machine={machine.state}
        >
          <Monitor aria-hidden="true" className="mt-0.5 size-4 shrink-0 text-muted-foreground" />
          <div className="min-w-0">
            <p className="truncate font-medium">
              <bdi>{plain(machine.label) || "Another machine"}</bdi>
            </p>
            <p className="text-muted-foreground text-xs [overflow-wrap:anywhere] [unicode-bidi:plaintext]">
              {[
                activeWords(
                  active(({ machine: on }) => on.environmentId === machine.environmentId),
                ),
                machineSays(machine, now) ?? "Linked in T3 Code",
              ]
                .filter(Boolean)
                .join(" · ")}
            </p>
          </div>
        </div>
      ))}
      {elsewhere && (
        <Act
          id="linked"
          icon={Pin}
          label={`${plain(pinned.label)}, on another machine`}
          onPress={() =>
            open({ threadId: pinned.threadId, environmentId: pinned.environmentId ?? undefined })
          }
        />
      )}
      {left !== null && <Say>{left}</Say>}
      <Say>
        You link a machine in T3 Code. Its active conversations stand in this list; the settled,
        archived and saved ones here are this device’s alone.
      </Say>
    </section>
  );
}

export function Workflows({
  vm,
  failed,
  now,
  age,
}: {
  vm: CompanionWorkflowsVm | null;
  failed: string | null;
  now: number;
  age(ms: number, now: number): string;
}) {
  const goingOn = vm?.runs.filter(({ endedAtMs }) => endedAtMs === null) ?? [];
  const ended = vm?.runs.filter(({ endedAtMs }) => endedAtMs !== null) ?? [];
  const line = (id: string, title: string, detail: string, onPress: () => void, asks = false) => (
    <button
      key={id}
      type="button"
      data-item={id}
      aria-label={`${plain(title)}, ${plain(detail)}`}
      className={cn(ROW, "min-h-11 py-1.5")}
      onClick={onPress}
    >
      {asks ? (
        <StateSign row={{ state: "needs_you", needs: "question" }} />
      ) : (
        <Workflow aria-hidden="true" className="size-4 text-muted-foreground" />
      )}
      <span className="flex min-w-0 flex-1 flex-col">
        <bdi className="truncate">{plain(title)}</bdi>
        <bdi className="truncate text-muted-foreground text-xs">{plain(detail)}</bdi>
      </span>
    </button>
  );
  const run = ({ runId, title, workflow, status, updatedAtMs }: (typeof goingOn)[number]) =>
    line(`run:${runId}`, title || workflow, `${status} · ${age(updatedAtMs, now)}`, () =>
      open({ workflowRunId: runId }),
    );
  return (
    <section aria-label="Workflows">
      <PanelHead title="Workflows" />
      {failed !== null && <Say alert>{failed}</Say>}
      {vm === null && failed === null && <Say>Reading the workflows.</Say>}
      {vm !== null && vm.questions.length > 0 && <Label>Asks you</Label>}
      {/* Answered in the conversation or the run itself, never from this list. */}
      {vm?.questions.map(({ runId, name, title, threadId, threadEnvironmentId, askedAtMs }) =>
        line(
          `ask:${runId}:${name}`,
          title || name,
          `Asks you · ${age(askedAtMs, now)}`,
          () =>
            open(
              threadId === null
                ? { workflowRunId: runId, workflowQuestionId: name }
                : {
                    threadId,
                    ...(threadEnvironmentId ? { environmentId: threadEnvironmentId } : {}),
                  },
            ),
          true,
        ),
      )}
      {goingOn.length > 0 && <Label>Running</Label>}
      {goingOn.map(run)}
      {ended.length > 0 && <Label>Ended</Label>}
      {ended.map(run)}
      {vm !== null && vm.runs.length === 0 && vm.questions.length === 0 && (
        <Say>No workflow has run lately.</Say>
      )}
    </section>
  );
}
