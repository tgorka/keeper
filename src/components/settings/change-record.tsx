/**
 * A change that a program proposed, as the record it is: every operation with every member as it was written (DR-12). Settings
 * lists it so, and the Changes stone has it folded under its sentence (all-in-river story 4.5).
 */
import { useState } from "react";
import { Button } from "@/components/ui/button";
import { quoted } from "@/lib/changes/quoted";
import type {
  WireHandInVm,
  WireNameVm,
  WireOperationVm,
  WireProposalVm,
  WireValueVm,
} from "@/lib/ipc/client";

export const WIRE_UNRESOLVED = "unresolved";
export const WIRE_HAND_IN =
  "A program hands in this result. Approved, it is a new file in the inbox, under To review.";
export const WIRE_NO_PLACE = "It names no place: you choose one when you file it.";
/** What it names changed after it was proposed (123.7; of the graph too since story 4.5). */
export const WIRE_CHANGED_SINCE_PROPOSED =
  "This changed after it was proposed; what is shown is what was proposed, and approving it would be refused.";
/** A proposed delete that recorded no revision of its file (123.7). */
export const WIRE_NO_PROPOSED_REVISION =
  "This delete recorded no revision of the file, so what it would delete cannot be shown, and it cannot be approved.";

/** What is in a file that a change makes or replaces: only its name, its place and its size are known here. */
export const NOT_SHOWN = {
  one: "keeper cannot show here what is in this file. If you approve it, you do so unseen.",
  many: "keeper cannot show here what is in these files. If you approve them, you do so unseen.",
};

const VALUE_PREVIEW_LIMIT = 512;

export function keyedItems<T>(
  items: ReadonlyArray<T>,
  baseKey: (item: T) => string,
): Array<{ key: string; item: T }> {
  const counts = new Map<string, number>();
  return items.map((item) => {
    const base = baseKey(item);
    const seen = counts.get(base) ?? 0;
    counts.set(base, seen + 1);
    return { key: `${base}#${seen}`, item };
  });
}

/**
 * What somebody else wrote: quoted, its direction of writing ends with it, and it stands on a ground of its own, so that marks a
 * program wrote end no quotation ({@link quoted}).
 */
export function QuotedData({ text }: { text: string }) {
  return (
    <q className="box-decoration-clone whitespace-pre-wrap rounded bg-muted px-1 py-px text-foreground">
      <bdi>{quoted(text)}</bdi>
    </q>
  );
}

/** Why it could not be approved: a question only while it is open. */
export function whyRefused(operation: WireOperationVm): string | null {
  if (!operation.changedSinceProposed) return null;
  const isUnrecorded =
    operation.kind === "delete" && !operation.values.some(({ field }) => field === "revision");
  return isUnrecorded ? WIRE_NO_PROPOSED_REVISION : WIRE_CHANGED_SINCE_PROPOSED;
}

interface OperationValueProps {
  kind: string;
  value: WireValueVm;
  isOpen: boolean;
}

function OperationValue({ kind, value, isOpen }: OperationValueProps) {
  const [expanded, setExpanded] = useState(false);
  const isGeneratedSummary = value.generated && value.field === "description_source";
  // A text somebody asks to put on a node stands there whole: approved, it may be a rule that agents
  // follow (D-92).
  const isText = /^(create|update)_content$/.test(kind) && !value.generated;
  const foldable = !isGeneratedSummary && !isText;
  const truncated = foldable && value.new.length > VALUE_PREVIEW_LIMIT && !expanded;
  const shownNew = truncated ? value.new.slice(0, VALUE_PREVIEW_LIMIT) : value.new;

  return (
    <li className="flex flex-wrap items-baseline gap-x-1.5 gap-y-1">
      <span className="text-muted-foreground">
        <bdi>{quoted(value.field)}</bdi>:
      </span>
      {value.generated && !isGeneratedSummary ? (
        <span className="rounded bg-muted px-1 text-meta text-muted-foreground">generated</span>
      ) : null}
      {/* Once it is decided, what is there now is no longer what it was. */}
      {isOpen && value.old !== null ? (
        <>
          <QuotedData text={value.old} />
          <span>→</span>
        </>
      ) : null}
      {isGeneratedSummary ? <span>generated summary</span> : null}
      <QuotedData text={shownNew} />
      {truncated ? (
        <Button
          type="button"
          onClick={() => setExpanded(true)}
          className="h-auto px-1.5 py-0.5 text-xs"
        >
          Show all
        </Button>
      ) : null}
    </li>
  );
}

/** A thing by its title and always its id, for two may have one title; what it is and where it lies, as far as that is known. */
function NameOf({ name: { id, title, kind, folder } }: { name: WireNameVm }) {
  const about = [title === null ? WIRE_UNRESOLVED : null, kind ?? null].filter(
    (one) => one !== null,
  );
  return (
    <>
      {title === null ? null : (
        <>
          <QuotedData text={title} />{" "}
        </>
      )}
      <QuotedData text={id} />
      {about.length === 0 ? null : ` (${about.join(", ")})`}
      {folder === undefined ? null : (
        <>
          {" in "}
          <QuotedData text={folder} />
        </>
      )}
    </>
  );
}

function OperationItem({ operation, isOpen }: { operation: WireOperationVm; isOpen: boolean }) {
  const names = keyedItems(operation.names, (name) => `${name.id}:${name.title ?? ""}`);
  const values = keyedItems(
    operation.values,
    (value) => `${value.field}:${value.old ?? ""}:${value.new}`,
  );
  const refused = isOpen ? whyRefused(operation) : null;

  return (
    <li data-testid="wire-op" className="space-y-1 rounded border border-border/60 p-2">
      <div className="flex flex-wrap items-baseline gap-x-2 gap-y-0.5">
        <span className="font-medium">
          <bdi>{quoted(operation.kind)}</bdi>
        </span>
        {names.map(({ key, item: name }) => (
          <span key={key}>
            <NameOf name={name} />
          </span>
        ))}
      </div>
      {operation.mentions === undefined ? null : (
        <ul className="space-y-1 pl-3 text-xs">
          {operation.mentions.map((name) => (
            <li key={name.id}>
              <span className="text-muted-foreground">names: </span>
              <NameOf name={name} />
            </li>
          ))}
        </ul>
      )}
      {operation.creates === undefined ? null : (
        <p className="pl-3 text-xs">
          <span className="text-muted-foreground">id:</span> <QuotedData text={operation.creates} />
        </p>
      )}
      {/* An edge has no title of its own: it is the two things it joins. */}
      {operation.edges === undefined ? null : (
        <ul className="space-y-1 pl-3 text-xs">
          {operation.edges.map((edge) => (
            <li key={edge.id}>
              <QuotedData text={edge.type} />
              <span className="text-muted-foreground"> from </span>
              <NameOf name={edge.from} />
              <span className="text-muted-foreground"> to </span>
              <NameOf name={edge.to} />
            </li>
          ))}
        </ul>
      )}
      {values.length > 0 ? (
        <ul className="space-y-1 pl-3 text-xs">
          {values.map(({ key, item: value }) => (
            <OperationValue kind={operation.kind} key={key} value={value} isOpen={isOpen} />
          ))}
        </ul>
      ) : null}
      {refused !== null ? <p className="text-held text-xs">{refused}</p> : null}
    </li>
  );
}

/** Above the buttons: that a person would say yes to a text they have not seen. An empty file has none. */
export function NotShown({ proposal }: { proposal: WireProposalVm }) {
  if (proposal.module !== "files" || proposal.status !== "open") return null;
  const files = proposal.operations.filter(
    ({ kind, names: [name], values }) =>
      (kind === "create" || kind === "replace") &&
      name?.kind !== "dir" &&
      !values.some(({ field, new: size }) => field === "size" && size === "0"),
  );
  if (files.length === 0) return null;
  return <p className="text-held text-sm">{files.length === 1 ? NOT_SHOWN.one : NOT_SHOWN.many}</p>;
}

/** How many there are of each kind, and every one of them. */
export function OperationsRecord({ proposal }: { proposal: WireProposalVm }) {
  const operations = keyedItems(
    proposal.operations,
    (op) =>
      `${op.kind}:${op.names.map((n) => n.id).join(",")}:${op.values.map((v) => v.field).join(",")}`,
  );
  return (
    <>
      {proposal.counts.length > 0 ? (
        <ul className="flex flex-wrap gap-2 text-xs text-muted-foreground">
          {proposal.counts.map((entry) => (
            <li key={entry.kind}>
              <bdi>{`${entry.count} × ${quoted(entry.kind)}`}</bdi>
            </li>
          ))}
        </ul>
      ) : null}
      {operations.length > 0 ? (
        <ul className="space-y-1 text-sm">
          {operations.map(({ key, item: op }) => (
            <OperationItem key={key} operation={op} isOpen={proposal.status === "open"} />
          ))}
        </ul>
      ) : null}
    </>
  );
}

function HandInNames({ label, names }: { label: string; names: ReadonlyArray<WireNameVm> }) {
  return (
    <div className="flex flex-wrap items-baseline gap-x-1.5 gap-y-0.5">
      <dt className="text-muted-foreground">{label}</dt>
      {names.map((name) => (
        <dd key={name.id}>
          <NameOf name={name} />
        </dd>
      ))}
    </div>
  );
}

/** What the file of a hand-in is tied to: the person approves it with the file. */
export function HandIn({ handIn }: { handIn: WireHandInVm }) {
  return (
    <div className="space-y-1 text-sm">
      <p>{WIRE_HAND_IN}</p>
      {handIn.place === null ? <p className="text-muted-foreground">{WIRE_NO_PLACE}</p> : null}
      <dl className="space-y-1">
        {handIn.place === null ? null : <HandInNames label="Meant for" names={[handIn.place]} />}
        {handIn.sources.length === 0 ? null : (
          <HandInNames label="Made from" names={handIn.sources} />
        )}
      </dl>
    </div>
  );
}
