/**
 * A graph node, read from the domain's replica and edited through its queue
 * (Graph view, a Files entry, a note on a drive).
 *
 * The panel renders `GraphNodeAnswerVm` and decides nothing: every revision an
 * edit needs is Rust's, every outcome sentence is Rust's, and an edit that has
 * not reached the server shows as waiting beside the accepted node — never as
 * the node's own. While one of its edits waits, the panel reads the node again
 * every {@link WAITING_POLL_MS}, so the outcome and then the replica's rows take
 * over without a click.
 *
 * Every edit is one explicit Save: nothing is sent while a person types.
 */
import { useCallback, useEffect, useRef, useState } from "react";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Textarea } from "@/components/ui/textarea";
import { logFailure } from "@/lib/failure";
import { graphEdit, graphIntentDismiss } from "@/lib/ipc/client";
import type { GraphConnectionVm } from "@/lib/ipc/gen/GraphConnectionVm";
import type { GraphEditVm } from "@/lib/ipc/gen/GraphEditVm";
import type { GraphIntentVm } from "@/lib/ipc/gen/GraphIntentVm";
import type { GraphNodeAnswerVm } from "@/lib/ipc/gen/GraphNodeAnswerVm";
import type { GraphNodeVm } from "@/lib/ipc/gen/GraphNodeVm";
import type { GraphPropertyVm } from "@/lib/ipc/gen/GraphPropertyVm";
import type { GraphValueInput } from "@/lib/ipc/gen/GraphValueInput";
import { isHeldInDrafts, settleDraft, takeDraft, useKeptDraft } from "@/lib/kept-drafts";
import { HeldWords } from "@/lib/kept-texts";
import { showEntryInFiles } from "@/lib/stores/files-target";
import { useHiddenViews } from "@/lib/stores/hidden-views";
import { syncErrorMessage } from "@/lib/stores/sync";
import { cn } from "@/lib/utils";
import { GraphCombobox } from "./graph-combobox";

/** How often a node with an edit waiting to sync is read again. */
export const WAITING_POLL_MS = 1500;

/** The kinds a person makes a node of, first the default. */
export const NODE_KINDS = ["Concept", "Collection", "Resource", "Guidance"];

export interface NodePanelProps {
  /** Reads the answer (by node id, entry or note); called again after every edit. */
  load: () => Promise<GraphNodeAnswerVm>;
  /** Changes when the thing shown changes, so the panel reads afresh. */
  loadKey: string;
  /** Focus another node (a connection's other end). */
  onFocusNode?: (nodeId: string) => void;
  /** After an edit was kept (the structure view reads again). */
  onChanged?: () => void;
  /** The host already shows the locked queue's sentence (the Graph view): not said twice. */
  queueShown?: boolean;
  /** The panel's host goes away ("Open in Files" took the person elsewhere). */
  onLeave?: () => void;
  className?: string;
}

/** One edit's answer as the panel shows it until the next one. */
type Said = { tone: "kept" | "refused"; sentence: string } | null;

export function NodePanel({
  load,
  loadKey,
  onFocusNode,
  onChanged,
  queueShown = false,
  onLeave,
  className,
}: NodePanelProps) {
  const [answer, setAnswer] = useState<GraphNodeAnswerVm | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  const [said, setSaid] = useState<Said>(null);
  const [busy, setBusy] = useState(false);

  const reload = useCallback(() => {
    load()
      .then((next) => {
        setAnswer(next);
        setFailed(null);
      })
      .catch((raw: unknown) => {
        logFailure("graph.node")(raw);
        setFailed(syncErrorMessage(raw, "This node could not be read here."));
      });
  }, [load]);

  // biome-ignore lint/correctness/useExhaustiveDependencies: `loadKey` names what `load` reads.
  useEffect(() => {
    setAnswer(null);
    setSaid(null);
    reload();
  }, [loadKey]);

  const node = answer?.node ?? null;
  const waiting = node?.intents.some((intent) => !intent.resolved) ?? false;
  useEffect(() => {
    if (!waiting) return;
    const timer = window.setInterval(reload, WAITING_POLL_MS);
    return () => window.clearInterval(timer);
  }, [waiting, reload]);

  const domain = answer?.domain ?? "";
  const edit = useCallback(
    async (change: GraphEditVm): Promise<boolean> => {
      setBusy(true);
      try {
        const result = await graphEdit(domain, change);
        setSaid({ tone: result.kept ? "kept" : "refused", sentence: result.sentence });
        if (result.kept) {
          onChanged?.();
          reload();
        }
        return result.kept;
      } catch (raw) {
        logFailure("graph.edit")(raw);
        setSaid({
          tone: "refused",
          sentence: syncErrorMessage(raw, "The edit was not kept."),
        });
        return false;
      } finally {
        setBusy(false);
      }
    },
    [domain, onChanged, reload],
  );

  const dismiss = (intent: GraphIntentVm) => {
    graphIntentDismiss(domain, intent.requestId).then(reload).catch(logFailure("graph.dismiss"));
  };

  if (failed !== null) {
    return (
      <section className={cn("p-3 text-muted-foreground text-sm", className)} aria-label="Node">
        {failed}
      </section>
    );
  }
  if (answer === null) {
    return (
      <section className={cn("p-3 text-muted-foreground text-sm", className)} aria-label="Node">
        Reading the graph…
      </section>
    );
  }
  if (node === null || answer.archivedNode !== null) {
    return (
      <section className={cn("flex flex-col gap-2 p-3 text-sm", className)} aria-label="Node">
        {queueShown ? null : <QueueSentence sentence={answer.queueSentence} />}
        {answer.sentence ? <p className="text-muted-foreground">{answer.sentence}</p> : null}
        {answer.createForEntry !== null ? (
          <Button
            type="button"
            size="sm"
            disabled={busy}
            onClick={() =>
              void edit({
                kind: "create_entry_node",
                entry_id: answer.createForEntry ?? "",
                title: answer.createTitle ?? "",
              })
            }
          >
            Create node
          </Button>
        ) : null}
        {answer.archivedNode !== null ? (
          <Button
            type="button"
            size="sm"
            variant="outline"
            disabled={busy}
            onClick={() =>
              void edit({ kind: "restore_node", node_id: answer.archivedNode?.id ?? "" })
            }
          >
            Restore node
          </Button>
        ) : null}
        <Said said={said} />
      </section>
    );
  }
  return (
    <section
      className={cn("flex min-w-0 flex-col gap-3 overflow-y-auto p-3 text-sm", className)}
      aria-label={`Node ${node.title}`}
    >
      <NodeHeader key={node.id} node={node} domain={domain} busy={busy} edit={edit} />
      {queueShown ? null : <QueueSentence sentence={answer.queueSentence} />}
      <Said said={said} />
      <Intents intents={node.intents} onDismiss={dismiss} onReload={reload} />
      <Properties node={node} busy={busy} edit={edit} />
      <Tags node={node} busy={busy} edit={edit} />
      <Connections node={node} busy={busy} edit={edit} onFocusNode={onFocusNode} />
      <Files domain={answer.domain} node={node} onLeave={onLeave} />
    </section>
  );
}

type Edit = (change: GraphEditVm) => Promise<boolean>;

function Said({ said }: { said: Said }) {
  if (said === null) return null;
  return (
    <p
      role="status"
      className={cn(
        "rounded-md border px-2 py-1 text-meta",
        said.tone === "refused" ? "border-destructive text-destructive" : "text-muted-foreground",
      )}
    >
      {said.sentence}
    </p>
  );
}

/** Why this device's edits of the domain cannot be read: never an empty view. */
function QueueSentence({ sentence }: { sentence: string | null }) {
  if (sentence === null) return null;
  return (
    <p role="alert" className="rounded-md border border-destructive px-2 py-1 text-meta">
      {sentence}
    </p>
  );
}

function SectionTitle({ children }: { children: string }) {
  return <h3 className="font-medium text-meta text-muted-foreground uppercase">{children}</h3>;
}

/** A pending edit's marker: dashed, never the accepted look. */
function PendingMark({ what }: { what: string | null }) {
  if (what === null) return null;
  return (
    <span className="rounded border border-dashed px-1 text-meta text-muted-foreground">
      {what} · waiting to sync
    </span>
  );
}

function NodeHeader({
  node,
  domain,
  busy,
  edit,
}: {
  node: GraphNodeVm;
  domain: string;
  busy: boolean;
  edit: Edit;
}) {
  const [editing, setEditing] = useState<"title" | "description" | null>(null);
  const [title, setTitle] = useState(node.title);
  const [description, setDescription] = useState(node.description ?? "");
  const [confirm, setConfirm] = useState(false);
  // The one field that is open, when it holds another text than the node.
  const draftKey = (field: "title" | "description") => JSON.stringify([domain, node.id, field]);
  const openingToken = useRef({});
  const draftWords = useRef<{
    field: "title" | "description";
    words: HeldWords;
    version: number;
  } | null>(null);
  const inFlightSave = useRef<{
    field: "title" | "description";
    words: HeldWords | null;
    version: number;
    value: string;
  } | null>(null);
  /**
   * Server-accepted value for a field whose `edit()` already succeeded while `reload()` has not
   * yet delivered the updated prop. Keeps an `A -> B -> A` revert dirty and rescue-eligible across
   * the window between `edit()` resolving `true` and props catching up to `B`.
   */
  const acceptedBaseline = useRef<{ field: "title" | "description"; value: string } | null>(null);
  const propBaseline = (field: "title" | "description") =>
    field === "title" ? node.title : (node.description ?? "");
  const baselineFor = (field: "title" | "description") => {
    const accepted = acceptedBaseline.current;
    if (accepted !== null && accepted.field === field) {
      if (propBaseline(field) === accepted.value) {
        acceptedBaseline.current = null;
      } else {
        return accepted.value;
      }
    }
    return propBaseline(field);
  };
  const ensureNodeDraft = (field: "title" | "description") => {
    if (draftWords.current !== null && draftWords.current.field === field) {
      return draftWords.current;
    }
    const prev = draftWords.current;
    if (prev !== null && !isHeldInDrafts(prev.words)) {
      prev.words.loosen();
    }
    const next = {
      field,
      words: new HeldWords("node", draftKey(field), () => `${node.title} (${field})`),
      version: 0,
    };
    draftWords.current = next;
    return next;
  };
  /**
   * Settle either the exact `(expectedWords, version)` saved by a completed request (never touching
   * a newer edit `v2` — including an `A -> B -> A` revert — or a fresh holder opened after Cancel),
   * or the active holder on explicit cancel/revert. Returns `true` only when no newer unsettled
   * edit remains open for `field`.
   */
  const settleNodeDraft = (
    field: "title" | "description",
    expectedWords?: HeldWords | null,
    version?: number,
  ): boolean => {
    if (expectedWords !== undefined) {
      const ver = version ?? 0;
      if (expectedWords !== null && ver > 0) settleDraft(expectedWords, ver);
      const current = draftWords.current;
      if (current === null) return true;
      if (current.field !== field || current.words !== expectedWords) return false;
      if (current.version > ver) return false;
      draftWords.current = null;
      return true;
    }
    const current = draftWords.current;
    if (current === null || current.field !== field) return true;
    if (current.version > 0) settleDraft(current.words, current.version);
    draftWords.current = null;
    return true;
  };
  const bindDraft = useKeptDraft(() => {
    if (editing === null) return null;
    const text = editing === "title" ? title : description;
    const was = baselineFor(editing);
    const saving = inFlightSave.current;
    const savingThis = saving !== null && saving.field === editing;
    if (savingThis) {
      // Compare against the in-flight submitted value (`B`), NOT the pre-save prop (`A`), so
      // reverting `A -> B -> A` while `B` is saving remains rescue-eligible on lock/leave.
      const current = draftWords.current;
      if (
        text === saving.value &&
        (current === null ||
          (current.field === editing &&
            current.words === saving.words &&
            current.version <= saving.version))
      ) {
        return null;
      }
      const entry = ensureNodeDraft(editing);
      return {
        key: draftKey(editing),
        kind: "node",
        text,
        name: `${node.title} (${editing})`,
        words: entry.words,
        version: entry.version || 1,
      };
    }
    if (text === was) return null;
    const entry = ensureNodeDraft(editing);
    return {
      key: draftKey(editing),
      kind: "node",
      text,
      name: `${node.title} (${editing})`,
      words: entry.words,
      version: entry.version || 1,
    };
  });
  useEffect(
    () => () => {
      const current = draftWords.current;
      if (current !== null && !isHeldInDrafts(current.words)) {
        current.words.loosen();
      }
    },
    [],
  );
  // biome-ignore lint/correctness/useExhaustiveDependencies: another node is another header (its key)
  useEffect(() => {
    const accepted = acceptedBaseline.current;
    if (accepted !== null && propBaseline(accepted.field) === accepted.value) {
      acceptedBaseline.current = null;
    }
    const [aTitle, aDescription] = [
      takeDraft(draftKey("title"), openingToken.current),
      takeDraft(draftKey("description"), openingToken.current),
    ];
    if (aTitle) {
      draftWords.current = { field: "title", words: aTitle.words, version: aTitle.version };
    } else if (aDescription) {
      draftWords.current = {
        field: "description",
        words: aDescription.words,
        version: aDescription.version,
      };
    } else if (draftWords.current !== null && draftWords.current.version > 0) {
      // A newer edit (`v2`, including an `A -> B -> A` revert) is still open while a reload
      // from `v1` arrived: preserve the newer edit instead of overwriting it.
      return;
    }
    setTitle(aTitle?.text ?? node.title);
    setDescription(aDescription?.text ?? node.description ?? "");
    setEditing(aTitle ? "title" : aDescription ? "description" : null);
  }, [node.title, node.description]);

  return (
    <header className="flex flex-col gap-2">
      <div className="flex flex-wrap items-center gap-2">
        <Badge variant="outline">{node.kind}</Badge>
        {node.lifecycle !== "active" ? <Badge variant="secondary">{node.lifecycle}</Badge> : null}
        {node.pending ? <PendingMark what="new" /> : null}
        {node.titleGenerated ? (
          <span className="text-meta text-muted-foreground">Title written by a model</span>
        ) : null}
      </div>
      {editing === "title" ? (
        <form
          className="flex gap-2"
          onSubmit={(event) => {
            event.preventDefault();
            const submittedValue = title;
            const savingEntry = draftWords.current?.field === "title" ? draftWords.current : null;
            const savingWords = savingEntry?.words ?? null;
            const savingVersion = savingEntry?.version ?? 0;
            const req = {
              field: "title" as const,
              words: savingWords,
              version: savingVersion,
              value: submittedValue,
            };
            inFlightSave.current = req;
            void edit({ kind: "set_title", node_id: node.id, title: submittedValue }).then(
              (kept) => {
                if (inFlightSave.current === req) inFlightSave.current = null;
                if (kept) {
                  if (settleNodeDraft("title", savingWords, savingVersion)) {
                    acceptedBaseline.current = null;
                    setEditing(null);
                  } else {
                    // Preserve `B` as the accepted baseline until `reload()` delivers `node.title === B`.
                    acceptedBaseline.current = { field: "title", value: submittedValue };
                  }
                }
              },
            );
          }}
        >
          <Input
            aria-label="Title"
            value={title}
            onChange={(e) => {
              const next = e.target.value;
              setTitle(next);
              const saving = inFlightSave.current;
              const savingThis = saving !== null && saving.field === "title";
              if (savingThis || next !== baselineFor("title")) {
                // During an active save of `B` (or before reload catches up to `B`), every edit
                // differing from `B` (including reverting `B -> A`) bumps version and stays rescued.
                const entry = ensureNodeDraft("title");
                entry.version += 1;
                void entry.words.turn;
                bindDraft();
              } else {
                settleNodeDraft("title");
              }
            }}
          />
          <Button type="submit" size="sm" disabled={busy}>
            Save
          </Button>
          <Button
            type="button"
            size="sm"
            variant="ghost"
            onClick={() => {
              inFlightSave.current = null;
              acceptedBaseline.current = null;
              settleNodeDraft("title");
              setTitle(node.title);
              setEditing(null);
            }}
          >
            Cancel
          </Button>
        </form>
      ) : (
        <div className="flex items-start gap-2">
          <h2 className="min-w-0 flex-1 break-words font-semibold text-title">{node.title}</h2>
          {node.editable ? (
            <Button type="button" size="xs" variant="ghost" onClick={() => setEditing("title")}>
              Rename
            </Button>
          ) : null}
        </div>
      )}
      {node.readOnlyReason ? (
        <p className="text-meta text-muted-foreground">{node.readOnlyReason}</p>
      ) : null}
      {editing === "description" ? (
        <form
          className="flex flex-col gap-2"
          onSubmit={(event) => {
            event.preventDefault();
            const submittedValue = description;
            const acceptedValue = submittedValue.trim() === "" ? "" : submittedValue;
            const savingEntry =
              draftWords.current?.field === "description" ? draftWords.current : null;
            const savingWords = savingEntry?.words ?? null;
            const savingVersion = savingEntry?.version ?? 0;
            const req = {
              field: "description" as const,
              words: savingWords,
              version: savingVersion,
              value: submittedValue,
            };
            inFlightSave.current = req;
            void edit({
              kind: "set_description",
              node_id: node.id,
              description: acceptedValue === "" ? null : acceptedValue,
            }).then((kept) => {
              if (inFlightSave.current === req) inFlightSave.current = null;
              if (kept) {
                if (settleNodeDraft("description", savingWords, savingVersion)) {
                  acceptedBaseline.current = null;
                  setEditing(null);
                } else {
                  // Preserve accepted `B` until `reload()` delivers `node.description ?? "" === B`.
                  acceptedBaseline.current = { field: "description", value: acceptedValue };
                }
              }
            });
          }}
        >
          <Textarea
            aria-label="Description"
            value={description}
            onChange={(e) => {
              const next = e.target.value;
              setDescription(next);
              const saving = inFlightSave.current;
              const savingThis = saving !== null && saving.field === "description";
              if (savingThis || next !== baselineFor("description")) {
                const entry = ensureNodeDraft("description");
                entry.version += 1;
                void entry.words.turn;
                bindDraft();
              } else {
                settleNodeDraft("description");
              }
            }}
            rows={4}
          />
          <div className="flex gap-2">
            <Button type="submit" size="sm" disabled={busy}>
              Save
            </Button>
            <Button
              type="button"
              size="sm"
              variant="ghost"
              onClick={() => {
                inFlightSave.current = null;
                acceptedBaseline.current = null;
                settleNodeDraft("description");
                setDescription(node.description ?? "");
                setEditing(null);
              }}
            >
              Cancel
            </Button>
          </div>
        </form>
      ) : (
        <div className="flex items-start gap-2">
          <p className="min-w-0 flex-1 whitespace-pre-wrap text-muted-foreground">
            {node.description ?? "No description."}
            {node.descriptionGenerated ? " (written by a model)" : ""}
          </p>
          {node.editable ? (
            <Button
              type="button"
              size="xs"
              variant="ghost"
              onClick={() => setEditing("description")}
            >
              Edit
            </Button>
          ) : null}
        </div>
      )}
      {!node.pending && node.mergedInto === null ? (
        <div>
          <Button
            type="button"
            size="xs"
            variant="ghost"
            disabled={busy}
            onClick={() =>
              node.lifecycle === "active"
                ? setConfirm(true)
                : void edit({ kind: "restore_node", node_id: node.id })
            }
          >
            {node.lifecycle === "active" ? "Archive node" : "Restore node"}
          </Button>
        </div>
      ) : null}
      <Confirm
        open={confirm}
        title={`Archive “${node.title}”?`}
        description="It leaves the graph's views; its history stays and it can be restored."
        action="Archive"
        onCancel={() => setConfirm(false)}
        onConfirm={() => {
          setConfirm(false);
          void edit({ kind: "archive_node", node_id: node.id });
        }}
      />
    </header>
  );
}

function Confirm(props: {
  open: boolean;
  title: string;
  description: string;
  action: string;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  return (
    <AlertDialog open={props.open} onOpenChange={(open) => (open ? undefined : props.onCancel())}>
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle>{props.title}</AlertDialogTitle>
          <AlertDialogDescription>{props.description}</AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel onClick={props.onCancel}>Cancel</AlertDialogCancel>
          <AlertDialogAction onClick={props.onConfirm}>{props.action}</AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  );
}

function Intents({
  intents,
  onDismiss,
  onReload,
}: {
  intents: GraphIntentVm[];
  onDismiss: (intent: GraphIntentVm) => void;
  onReload: () => void;
}) {
  if (intents.length === 0) return null;
  return (
    <section aria-label="Edits from this device" className="flex flex-col gap-1">
      <SectionTitle>Edits from this device</SectionTitle>
      <ul className="flex flex-col gap-1">
        {intents.map((intent) => (
          <li
            key={intent.requestId}
            className={cn(
              "flex items-start gap-2 rounded-md border px-2 py-1",
              !intent.resolved && "border-dashed",
              (intent.tone === "refused" || intent.tone === "conflict") && "border-destructive",
            )}
          >
            <div className="min-w-0 flex-1">
              {intent.summary ? <p className="truncate">{intent.summary}</p> : null}
              <p className="text-meta text-muted-foreground">{intent.sentence}</p>
            </div>
            {intent.resolved ? (
              <Button
                type="button"
                size="xs"
                variant="ghost"
                onClick={() => {
                  onDismiss(intent);
                  if (intent.tone === "conflict") onReload();
                }}
              >
                {intent.tone === "conflict" ? "Reload" : "Dismiss"}
              </Button>
            ) : null}
          </li>
        ))}
      </ul>
    </section>
  );
}

type ValueType = "text" | "number" | "boolean";

function valueInput(type: ValueType, raw: string): GraphValueInput {
  if (type === "number") return { kind: "number", value: raw };
  if (type === "boolean") return { kind: "boolean", value: raw === "true" };
  return { kind: "text", value: raw };
}

function ValueEditor({
  type,
  value,
  onType,
  onValue,
}: {
  type: ValueType;
  value: string;
  onType: (type: ValueType) => void;
  onValue: (value: string) => void;
}) {
  return (
    <>
      <select
        aria-label="Value type"
        className="h-8 rounded-md border bg-background px-1 text-sm"
        value={type}
        onChange={(e) => onType(e.target.value as ValueType)}
      >
        <option value="text">Text</option>
        <option value="number">Number</option>
        <option value="boolean">Yes / no</option>
      </select>
      {type === "boolean" ? (
        <select
          aria-label="Value"
          className="h-8 rounded-md border bg-background px-1 text-sm"
          value={value === "true" ? "true" : "false"}
          onChange={(e) => onValue(e.target.value)}
        >
          <option value="true">true</option>
          <option value="false">false</option>
        </select>
      ) : (
        <Input aria-label="Value" value={value} onChange={(e) => onValue(e.target.value)} />
      )}
    </>
  );
}

function typeOf(property: GraphPropertyVm): ValueType {
  if (property.valueKind === "number") return "number";
  if (property.valueKind === "boolean") return "boolean";
  return "text";
}

function Properties({ node, busy, edit }: { node: GraphNodeVm; busy: boolean; edit: Edit }) {
  const [editing, setEditing] = useState<string | null>(null);
  const [type, setType] = useState<ValueType>("text");
  const [value, setValue] = useState("");
  const [adding, setAdding] = useState(false);
  const [key, setKey] = useState("");
  const [removing, setRemoving] = useState<string | null>(null);

  const start = (property: GraphPropertyVm) => {
    setEditing(property.key);
    setType(typeOf(property));
    setValue(property.display);
  };

  return (
    <section aria-label="Properties" className="flex flex-col gap-1">
      <SectionTitle>Properties</SectionTitle>
      {node.properties.length === 0 ? (
        <p className="text-muted-foreground">No properties.</p>
      ) : null}
      <ul className="flex flex-col gap-1">
        {node.properties.map((property) => (
          <li key={property.key} className="flex flex-col gap-1">
            {editing === property.key ? (
              <form
                className="flex flex-wrap items-center gap-2"
                onSubmit={(event) => {
                  event.preventDefault();
                  void edit({
                    kind: "set_property",
                    node_id: node.id,
                    key: property.key,
                    value: valueInput(type, value),
                  }).then((kept) => {
                    if (kept) setEditing(null);
                  });
                }}
              >
                <span className="font-mono text-meta">{property.key}</span>
                <ValueEditor type={type} value={value} onType={setType} onValue={setValue} />
                <Button type="submit" size="xs" disabled={busy}>
                  Save
                </Button>
                <Button type="button" size="xs" variant="ghost" onClick={() => setEditing(null)}>
                  Cancel
                </Button>
              </form>
            ) : (
              <div className="flex items-baseline gap-2">
                <span className="shrink-0 font-mono text-meta text-muted-foreground">
                  {property.key}
                </span>
                <span className="min-w-0 flex-1 truncate" title={property.display}>
                  {property.display}
                </span>
                <PendingMark what={property.pending} />
                {node.editable && property.editable ? (
                  <Button type="button" size="xs" variant="ghost" onClick={() => start(property)}>
                    Edit
                  </Button>
                ) : null}
                {node.editable && property.removable ? (
                  <Button
                    type="button"
                    size="xs"
                    variant="ghost"
                    aria-label={`Remove ${property.key}`}
                    onClick={() => setRemoving(property.key)}
                  >
                    Remove
                  </Button>
                ) : null}
              </div>
            )}
            {property.reason && !property.editable ? (
              <p className="text-meta text-muted-foreground">{property.reason}</p>
            ) : null}
          </li>
        ))}
      </ul>
      {node.editable ? (
        adding ? (
          <form
            className="flex flex-wrap items-center gap-2"
            onSubmit={(event) => {
              event.preventDefault();
              void edit({
                kind: "set_property",
                node_id: node.id,
                key,
                value: valueInput(type, value),
              }).then((kept) => {
                if (kept) {
                  setAdding(false);
                  setKey("");
                  setValue("");
                }
              });
            }}
          >
            <GraphCombobox
              domain={node.domain}
              field="property_keys"
              label="Property name"
              placeholder="namespace:name"
              kinds={[node.kind]}
              createLabel="New property"
              keepText
              value={key}
              onTextChange={setKey}
              onPick={(pick) => {
                if (pick.kind === "value") setKey(pick.value);
                if (pick.kind === "create") setKey(pick.text);
              }}
              className="w-44"
            />
            <ValueEditor type={type} value={value} onType={setType} onValue={setValue} />
            <Button type="submit" size="xs" disabled={busy || key.trim() === ""}>
              Save
            </Button>
            <Button type="button" size="xs" variant="ghost" onClick={() => setAdding(false)}>
              Cancel
            </Button>
          </form>
        ) : (
          <div>
            <Button
              type="button"
              size="xs"
              variant="outline"
              onClick={() => {
                setAdding(true);
                setType("text");
                setValue("");
              }}
            >
              Add property
            </Button>
          </div>
        )
      ) : null}
      <Confirm
        open={removing !== null}
        title={`Remove ${removing ?? ""}?`}
        description="The node's history keeps the value it had."
        action="Remove"
        onCancel={() => setRemoving(null)}
        onConfirm={() => {
          const key = removing ?? "";
          setRemoving(null);
          void edit({ kind: "remove_property", node_id: node.id, key });
        }}
      />
    </section>
  );
}

function Tags({ node, busy, edit }: { node: GraphNodeVm; busy: boolean; edit: Edit }) {
  return (
    <section aria-label="Tags" className="flex flex-col gap-1">
      <SectionTitle>Tags</SectionTitle>
      <ul className="flex flex-wrap gap-1">
        {node.tags.length === 0 ? <li className="text-muted-foreground">No tags.</li> : null}
        {node.tags.map((tag) => (
          <li
            key={tag.text}
            className={cn(
              "inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-meta",
              tag.pending !== null && "border-dashed text-muted-foreground",
            )}
            title={tag.pending ? `${tag.pending} · waiting to sync` : (tag.label ?? undefined)}
          >
            {tag.text}
            {tag.pending ? <span className="sr-only">{tag.pending}, waiting to sync</span> : null}
            {node.editable && tag.pending === null ? (
              <button
                type="button"
                className="rounded px-0.5 text-muted-foreground hover:text-foreground"
                aria-label={`Remove tag ${tag.text}`}
                disabled={busy}
                onClick={() => void edit({ kind: "remove_tag", node_id: node.id, tag: tag.text })}
              >
                ×
              </button>
            ) : null}
          </li>
        ))}
      </ul>
      {node.editable ? (
        <GraphCombobox
          domain={node.domain}
          field="tags"
          label="Add tag"
          placeholder="Add a tag"
          createLabel="Add new tag"
          disabled={busy}
          onPick={(pick) => {
            const tag =
              pick.kind === "value" ? pick.value : pick.kind === "create" ? pick.text : "";
            if (tag !== "") void edit({ kind: "add_tag", node_id: node.id, tag });
          }}
        />
      ) : null}
    </section>
  );
}

/** Connections grouped by relation and direction, outgoing first. */
function groups(connections: GraphConnectionVm[]): [string, GraphConnectionVm[]][] {
  const map = new Map<string, GraphConnectionVm[]>();
  for (const connection of connections) {
    const key = `${connection.direction === "out" ? "→" : "←"} ${connection.relation}`;
    map.set(key, [...(map.get(key) ?? []), connection]);
  }
  return [...map.entries()].sort(([a], [b]) => a.localeCompare(b));
}

function Connections({
  node,
  busy,
  edit,
  onFocusNode,
}: {
  node: GraphNodeVm;
  busy: boolean;
  edit: Edit;
  onFocusNode?: (nodeId: string) => void;
}) {
  const [archiving, setArchiving] = useState<GraphConnectionVm | null>(null);
  return (
    <section aria-label="Connections" className="flex flex-col gap-1">
      <SectionTitle>Connections</SectionTitle>
      {node.connections.length === 0 ? (
        <p className="text-muted-foreground">No connections.</p>
      ) : null}
      {groups(node.connections).map(([group, rows]) => (
        <div key={group} className="flex flex-col gap-0.5">
          <h4 className="font-mono text-meta text-muted-foreground">{group}</h4>
          <ul className="flex flex-col gap-0.5">
            {rows.map((connection) => (
              <li
                key={connection.edgeId}
                className={cn(
                  "flex items-center gap-2",
                  connection.lifecycle !== "active" && "text-muted-foreground line-through",
                )}
              >
                <button
                  type="button"
                  className="min-w-0 flex-1 truncate text-left hover:underline"
                  onClick={() => onFocusNode?.(connection.other.id)}
                >
                  {connection.other.title}
                </button>
                <span className="shrink-0 text-meta text-muted-foreground">
                  {connection.other.kind}
                </span>
                <PendingMark what={connection.pending} />
                {node.editable && connection.pending === null ? (
                  connection.lifecycle === "active" ? (
                    <Button
                      type="button"
                      size="xs"
                      variant="ghost"
                      disabled={busy}
                      aria-label={`Archive connection to ${connection.other.title}`}
                      onClick={() => setArchiving(connection)}
                    >
                      Archive
                    </Button>
                  ) : (
                    <Button
                      type="button"
                      size="xs"
                      variant="ghost"
                      disabled={busy}
                      onClick={() =>
                        void edit({ kind: "restore_connection", edge_id: connection.edgeId })
                      }
                    >
                      Restore
                    </Button>
                  )
                ) : null}
              </li>
            ))}
          </ul>
        </div>
      ))}
      {node.connectionsSentence ? (
        <p className="text-meta text-muted-foreground">{node.connectionsSentence}</p>
      ) : null}
      {node.editable ? <AddConnection node={node} busy={busy} edit={edit} /> : null}
      <Confirm
        open={archiving !== null}
        title={`Archive the connection to “${archiving?.other.title ?? ""}”?`}
        description="It leaves the graph's views; its history stays and it can be restored."
        action="Archive"
        onCancel={() => setArchiving(null)}
        onConfirm={() => {
          const edgeId = archiving?.edgeId ?? "";
          setArchiving(null);
          void edit({ kind: "archive_connection", edge_id: edgeId });
        }}
      />
    </section>
  );
}

function AddConnection({ node, busy, edit }: { node: GraphNodeVm; busy: boolean; edit: Edit }) {
  const [open, setOpen] = useState(false);
  const [relation, setRelation] = useState("");
  const [outgoing, setOutgoing] = useState(true);
  const [newTitle, setNewTitle] = useState<string | null>(null);
  const [newKind, setNewKind] = useState(NODE_KINDS[0]);

  const connect = (change: GraphEditVm) =>
    void edit(change).then((kept) => {
      if (kept) {
        setOpen(false);
        setNewTitle(null);
      }
    });

  if (!open) {
    return (
      <div>
        <Button type="button" size="xs" variant="outline" onClick={() => setOpen(true)}>
          Add connection
        </Button>
      </div>
    );
  }
  return (
    <fieldset className="flex flex-col gap-2 rounded-md border p-2">
      <legend className="px-1 text-meta text-muted-foreground">Add connection</legend>
      <div className="flex flex-wrap items-center gap-2">
        <select
          aria-label="Direction"
          className="h-8 rounded-md border bg-background px-1 text-sm"
          value={outgoing ? "out" : "in"}
          onChange={(e) => setOutgoing(e.target.value === "out")}
        >
          <option value="out">This node →</option>
          <option value="in">← to this node</option>
        </select>
        <GraphCombobox
          domain={node.domain}
          field="relations"
          label="Relation"
          placeholder="Relation, e.g. ex:cites"
          createLabel="New relation"
          keepText
          value={relation}
          onTextChange={setRelation}
          onPick={(pick) => {
            if (pick.kind === "value") setRelation(pick.value);
            if (pick.kind === "create") setRelation(pick.text);
          }}
          className="w-48"
        />
      </div>
      {newTitle === null ? (
        <GraphCombobox
          domain={node.domain}
          field="nodes"
          label="Connect to"
          placeholder="Find a node"
          createLabel="Create"
          disabled={busy || relation.trim() === ""}
          onPick={(pick) => {
            if (pick.kind === "node") {
              connect({
                kind: "connect",
                node_id: node.id,
                relation,
                outgoing,
                target: { kind: "existing", id: pick.node.id },
              });
            } else if (pick.kind === "create") {
              setNewTitle(pick.text);
            }
          }}
        />
      ) : (
        <form
          className="flex flex-wrap items-center gap-2"
          onSubmit={(event) => {
            event.preventDefault();
            connect({
              kind: "connect",
              node_id: node.id,
              relation,
              outgoing,
              target: { kind: "new", title: newTitle, node_kind: newKind },
            });
          }}
        >
          <Input
            aria-label="New node title"
            value={newTitle}
            onChange={(e) => setNewTitle(e.target.value)}
            className="w-48"
          />
          <select
            aria-label="New node kind"
            className="h-8 rounded-md border bg-background px-1 text-sm"
            value={newKind}
            onChange={(e) => setNewKind(e.target.value)}
          >
            {NODE_KINDS.map((kind) => (
              <option key={kind} value={kind}>
                {kind}
              </option>
            ))}
          </select>
          <Button type="submit" size="xs" disabled={busy}>
            Create and connect
          </Button>
          <Button type="button" size="xs" variant="ghost" onClick={() => setNewTitle(null)}>
            Back
          </Button>
        </form>
      )}
      <div>
        <Button type="button" size="xs" variant="ghost" onClick={() => setOpen(false)}>
          Close
        </Button>
      </div>
    </fieldset>
  );
}

/** The control that shows a node's bound file in Files, its drive's folder open and it selected. */
export const OPEN_IN_FILES_LABEL = "Open in Files";

function Files({
  domain,
  node,
  onLeave,
}: {
  domain: string;
  node: GraphNodeVm;
  onLeave?: () => void;
}) {
  const filesHidden = useHiddenViews().includes("files");
  if (node.files.length === 0) return null;
  return (
    <section aria-label="Files" className="flex flex-col gap-1">
      <SectionTitle>Files</SectionTitle>
      <ul className="flex flex-col gap-0.5">
        {node.files.map((file) => (
          <li key={file.entryId} className="flex min-w-0 items-center gap-2">
            <span className="min-w-0 flex-1 truncate font-mono text-meta" title={file.place}>
              {file.place}
            </span>
            {file.drive !== null && file.folder !== null && !filesHidden ? (
              <Button
                type="button"
                size="xs"
                variant="ghost"
                className="shrink-0"
                aria-label={`${OPEN_IN_FILES_LABEL}: ${file.place}`}
                onClick={() => {
                  showEntryInFiles({
                    domain,
                    drive: file.drive ?? "",
                    folder: file.folder ?? "",
                    entryId: file.entryId,
                  });
                  onLeave?.();
                }}
              >
                {OPEN_IN_FILES_LABEL}
              </Button>
            ) : null}
          </li>
        ))}
      </ul>
    </section>
  );
}
