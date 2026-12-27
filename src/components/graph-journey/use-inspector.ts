/**
 * The inspector's data (journey E02-REQ-23 … E02-REQ-25, E02-REQ-31; RJ/AD-3, INV-12): one node's
 * model from `graph.view_node`, re-read on every `graph.watch` tick, and the person's edits through
 * `graph.edit` — one call per changed field (one per tag), in order — all through `CoreClient`.
 *
 * **Pending is never accepted** (`keeper-graph` `ui.rs`). The model shows the replica's accepted
 * values with a `pending` mark beside a property an edit waits on; the inspector never merges the
 * two. A saved edit is shown over the accepted value ("Saved on this device · syncing") until a
 * re-read reports its property no longer pending — tags carry no such mark, so theirs lasts until
 * a watch tick names this node (or says more changed than it names). The model's own `pending` mark is shown on its field too, so a
 * queued edit stays visible after the panel forgets what it saved.
 *
 * **Two doors** (KD/AD-10). The person's door answers `{ok, kept, sentence}`: only `kept: true` is
 * saved. A door that only proposes (the Web UI) answers `graph.propose`'s document — `{ok,
 * request_id, descriptor, outcome: {outcome, …}, fenced}` (`module.rs` `applied()`): a proposal the
 * server holds (proposed, accepted, pending, pending_visibility) shows "Proposed — decide it in
 * keeper" and the accepted values with a "Proposed" chip; a rejected or conflicting one, or a
 * refusal, keeps the draft with its sentence under the field.
 *
 * **One node, one generation.** Every read and save belongs to the node and generation it started
 * for (a new node, or the panel folded and unfolded, is a new generation): an answer for an older
 * one is dropped, and a save re-reads only while its generation is current.
 */
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { type CoreClient, coreClient, isCoreError } from "@/lib/core";
import type {
  DomainVm,
  GraphEditVm,
  GraphInspectorPropertyVm,
  GraphRiverPriority,
  GraphStoneMode,
  GraphValueInput,
  GraphViewNodeOutput,
} from "@/lib/core/gen/operations";
import { sentenceOf } from "./core-sentence";
import type { RiverTick } from "./use-river";

/** The keys the inspector shows as its fixed rows, never again among the other properties. */
export const STATUS_KEY = "okf:status";
export const PRIORITY_KEY = "keeper:priority";
export const EXTRA_KEY = "okf:extra";
export const LOCATOR_KEY = "$locator";
const FIXED = new Set([STATUS_KEY, PRIORITY_KEY, EXTRA_KEY, LOCATOR_KEY]);

export interface ViewDraft {
  mode: GraphStoneMode;
  rows: number;
  sort: string;
}

/** What the inspector's editable fields hold. */
export interface Draft {
  priority: GraphRiverPriority;
  /** `okf:status` as text; empty is none. */
  status: string;
  tags: string[];
  /**
   * Every other editable property, as text (a number's digits) or a boolean, by key: a Map, so a
   * key such as `constructor` is the node's own and never an object's member (INV-12).
   */
  properties: ReadonlyMap<string, string | boolean>;
  /** A collection's stone view. */
  view: ViewDraft | null;
}

/** One editable field: a fixed one, or `property:<key>`. */
export type FieldId = "priority" | "status" | "tags" | "view" | `property:${string}`;

export type InspectorStatus = "idle" | "loading" | "ready" | "failed" | "gone";

/** The sentence a node no longer here shows (E02-REQ-23). */
export const GONE_SENTENCE = "This node is no longer in this drive.";
/** The line a saved edit shows until it is no longer pending (E02-REQ-25). */
export const SAVED_SENTENCE = "Saved on this device · syncing";
/** The line a proposal shows (E02-REQ-31, KD/AD-10). */
export const PROPOSED_SENTENCE = "Proposed — decide it in keeper";

/** The other properties the inspector lists, in the model's order. */
export function otherProperties(model: GraphViewNodeOutput): GraphInspectorPropertyVm[] {
  return model.properties.filter((p) => !FIXED.has(p.key) && p.key !== "okf:directory");
}

export function propertyOf(
  model: GraphViewNodeOutput,
  key: string,
): GraphInspectorPropertyVm | undefined {
  return model.properties.find((p) => p.key === key);
}

/**
 * Why the person may not change Status here, or `null` when they may: a node they may not edit,
 * or an `okf:status` the model locks, is a locked row like any other property.
 */
export function statusLock(model: GraphViewNodeOutput): string | null {
  if (!model.editable) return model.read_only_reason ?? "Not editable here.";
  const status = propertyOf(model, STATUS_KEY);
  if (status !== undefined && !status.editable) return status.reason ?? "Not editable here.";
  return null;
}

/** Whether `key`'s edit waits in the queue, as the model says. */
function waiting(model: GraphViewNodeOutput, key: string): boolean {
  return model.properties.some((p) => p.key === key && p.pending != null);
}

/**
 * The model's own pending mark for `field` ("setting", "removing"), or `null`: a queued edit shows
 * as one whatever this panel remembers, and a property only a queued edit holds is never shown as
 * accepted.
 */
export function pendingMark(model: GraphViewNodeOutput | null, field: FieldId): string | null {
  const key = pendingKey(field);
  if (model === null || key === null) return null;
  return model.properties.find((p) => p.key === key)?.pending ?? null;
}

/** Whether any of the model's properties waits in the queue. */
export function anyPending(model: GraphViewNodeOutput | null): boolean {
  return model?.properties.some((p) => p.pending != null) ?? false;
}

/** The reasons a node is no longer here (`river.rs` `Unknown`, the fixture's unknown node). */
const GONE_REASONS = new Set(["unknown_domain", "unknown_node"]);

/** The model's accepted values as a draft. */
export function draftOf(model: GraphViewNodeOutput): Draft {
  const status = propertyOf(model, STATUS_KEY);
  const properties = new Map<string, string | boolean>();
  for (const p of otherProperties(model)) {
    if (!p.editable) continue;
    properties.set(p.key, p.kind === "boolean" ? p.value === true : p.display);
  }
  return {
    priority: model.node.priority,
    status: status === undefined ? "" : status.display,
    tags: [...model.tags],
    properties,
    view:
      model.view == null
        ? null
        : { mode: model.view.mode, rows: model.view.rows, sort: model.view.sort },
  };
}

type FieldValue = Draft[keyof Omit<Draft, "properties">] | string | boolean | undefined;

const PROPERTY = "property:";

export function fieldValue(draft: Draft, field: FieldId): FieldValue {
  if (field.startsWith(PROPERTY)) return draft.properties.get(field.slice(PROPERTY.length));
  return draft[field as Exclude<FieldId, `property:${string}`>];
}

function withField(draft: Draft, field: FieldId, value: FieldValue): Draft {
  if (field.startsWith(PROPERTY)) {
    const key = field.slice(PROPERTY.length);
    const properties = new Map(draft.properties);
    if (value === undefined) properties.delete(key);
    else properties.set(key, value as string | boolean);
    return { ...draft, properties };
  }
  return { ...draft, [field]: value };
}

/** A value as it would be written: text trimmed, so whitespace alone is no value. */
function trimmed(value: FieldValue): FieldValue {
  return typeof value === "string" ? value.trim() : value;
}

/** A value as two drafts compare it: as written, and tags as a set (their order is no change). */
function comparable(value: FieldValue): FieldValue {
  const written = trimmed(value);
  return Array.isArray(written) ? [...written].sort() : written;
}

const same = (a: FieldValue, b: FieldValue) =>
  JSON.stringify(comparable(a)) === JSON.stringify(comparable(b));

function fieldsOf(draft: Draft): FieldId[] {
  return [
    "priority",
    "status",
    "tags",
    ...(draft.view === null ? [] : (["view"] as FieldId[])),
    ...[...draft.properties.keys()].map((key): FieldId => `property:${key}`),
  ];
}

/** Whether the person may change `field` of `model` here at all. */
function editableField(model: GraphViewNodeOutput, field: FieldId): boolean {
  if (!model.editable) return false;
  if (field === "status") return statusLock(model) === null;
  if (field.startsWith(PROPERTY)) {
    return propertyOf(model, field.slice(PROPERTY.length))?.editable ?? false;
  }
  return true;
}

/** The property whose `pending` mark says a field's edit still waits; tags have none. */
export function pendingKey(field: FieldId): string | null {
  switch (field) {
    case "priority":
      return PRIORITY_KEY;
    case "status":
      return STATUS_KEY;
    case "view":
      return EXTRA_KEY;
    case "tags":
      return null;
    default:
      return field.slice(PROPERTY.length);
  }
}

/** The `graph.edit` calls that turn `from` into `to` for `field` (one per tag). */
function editsFor(
  node: string,
  field: FieldId,
  from: Draft,
  to: Draft,
  model: GraphViewNodeOutput,
): GraphEditVm[] {
  switch (field) {
    case "priority":
      return [{ kind: "set_priority", node_id: node, priority: to.priority }];
    case "status": {
      const status = to.status.trim();
      if (status === "") {
        return from.status.trim() === ""
          ? []
          : [{ kind: "remove_property", node_id: node, key: STATUS_KEY }];
      }
      return [
        {
          kind: "set_property",
          node_id: node,
          key: STATUS_KEY,
          value: { kind: "text", value: status },
        },
      ];
    }
    case "tags":
      return [
        ...to.tags
          .filter((tag) => !from.tags.includes(tag))
          .map((tag): GraphEditVm => ({ kind: "add_tag", node_id: node, tag })),
        ...from.tags
          .filter((tag) => !to.tags.includes(tag))
          .map((tag): GraphEditVm => ({ kind: "remove_tag", node_id: node, tag })),
      ];
    case "view":
      if (to.view === null) return [];
      // A sort nobody touched is not written: an unchosen stone keeps defaulting to `updated`.
      return [
        {
          kind: "set_view",
          node_id: node,
          ...to.view,
          sort: to.view.sort === from.view?.sort ? undefined : to.view.sort,
        },
      ];
    default: {
      const key = field.slice(PROPERTY.length);
      const value = to.properties.get(key);
      const kind = propertyOf(model, key)?.kind;
      if (value === undefined) return [];
      if (typeof value === "boolean") {
        return [{ kind: "set_property", node_id: node, key, value: { kind: "boolean", value } }];
      }
      const text = value.trim();
      if (text === "") {
        const before = from.properties.get(key);
        return typeof before === "string" && before.trim() === ""
          ? []
          : [{ kind: "remove_property", node_id: node, key }];
      }
      const input: GraphValueInput =
        kind === "number" ? { kind: "number", value: text } : { kind: "text", value: text };
      return [{ kind: "set_property", node_id: node, key, value: input }];
    }
  }
}

/** `tags` once `edit` (an `add_tag` or `remove_tag`) is kept. */
function afterTagEdit(tags: string[], edit: GraphEditVm): string[] {
  if (edit.kind === "add_tag") return tags.includes(edit.tag) ? tags : [...tags, edit.tag];
  if (edit.kind === "remove_tag") return tags.filter((tag) => tag !== edit.tag);
  return tags;
}

/** What one `graph.edit` answer means for its field. */
export type Verdict =
  | { kind: "kept" }
  | { kind: "proposed" }
  | { kind: "refused"; sentence: string };

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

/** The first of `values` that is words, if any. */
function words(...values: unknown[]): string | null {
  for (const value of values) {
    if (typeof value === "string" && value.trim() !== "") return value;
  }
  return null;
}

/**
 * The outcomes of a proposal the server holds: the person decides it in keeper. Never `pending`:
 * keeper-graph words a send that failed or was refused for good that way too (`module.rs`
 * `outcome()`: a `cause`, or a terminal `state` and `code`).
 */
const HELD = new Set(["proposed", "accepted", "pending_visibility"]);

/**
 * A `graph.edit` answer read by door: `{ok, kept, sentence}` from the person's door (only
 * `kept: true` is saved), else `graph.propose`'s document (`module.rs` `applied()` / `outcome()`).
 */
export function verdictOf(answer: unknown): Verdict {
  const a = isRecord(answer) ? answer : {};
  const refused = (...values: unknown[]): Verdict => ({
    kind: "refused",
    sentence: words(...values) ?? "keeper did not keep this edit.",
  });
  if (typeof a.kept === "boolean") {
    return a.ok === true && a.kept ? { kind: "kept" } : refused(a.sentence, a.detail);
  }
  if (a.ok !== true) return refused(a.detail, a.sentence, a.error);
  // The domain was fenced on this device as the answer came: nothing it says stands.
  if (a.fenced === true) {
    return refused("keeper could not send this proposal: this drive is fenced on this device.");
  }
  const outcome = isRecord(a.outcome) ? a.outcome : null;
  if (outcome === null) return refused("keeper could not read what became of this proposal.");
  // keeper could not read the outcome: `{ok: false, error: "pending", detail}`.
  if (outcome.ok === false) return refused(outcome.detail, outcome.error);
  const name = outcome.outcome;
  if (typeof name === "string" && HELD.has(name)) return { kind: "proposed" };
  if (name === "pending") {
    // A failed send (`cause`) or a terminal refusal (`state` with its `code`): never proposed.
    const why = words(outcome.cause, outcome.code, outcome.state);
    return refused(
      why === null
        ? "keeper could not send this proposal."
        : `keeper could not send this proposal: ${why}.`,
    );
  }
  if (name === "conflict") {
    return refused(outcome.detail, "This proposal conflicts with a newer change to this node.");
  }
  const reason = words(outcome.reason);
  return refused(
    outcome.detail,
    reason === null ? null : `keeper rejected this proposal: ${reason}.`,
    "keeper rejected this proposal.",
  );
}

/** A saved field shown over the accepted value until it is no longer pending. */
interface Saved {
  value: FieldValue;
}

interface InspectorState {
  node: string | null;
  /** `${server} ${domain}` of the drive `model` was actually loaded from; `null` until ready. */
  driveKey: string | null;
  status: InspectorStatus;
  model: GraphViewNodeOutput | null;
  /** The panel's error line (a failed read), or `null`. */
  error: string | null;
  editing: boolean;
  /** What the fields hold while editing. */
  draft: Draft | null;
  /** The values the fields started from: a field whose accepted value moves off it changed elsewhere. */
  base: Draft | null;
  saving: boolean;
  /** A refused field's sentence, under it. */
  fieldErrors: Partial<Record<FieldId, string>>;
  /** A rejected save's sentence, at the panel's foot. */
  saveError: string | null;
  saved: Partial<Record<FieldId, Saved>>;
  proposed: FieldId[];
}

const IDLE: InspectorState = {
  node: null,
  driveKey: null,
  status: "idle",
  model: null,
  error: null,
  editing: false,
  draft: null,
  base: null,
  saving: false,
  fieldErrors: {},
  saveError: null,
  saved: {},
  proposed: [],
};

export interface Inspector extends InspectorState {
  /** The values shown: accepted, with saved fields over them; the draft while editing. */
  shown: Draft | null;
  /** While editing: a field whose accepted value moved since Edit, with what it reads now. */
  changedElsewhere(field: FieldId): FieldValue | null;
  retry(): void;
  edit(): void;
  cancel(): void;
  change(field: FieldId, value: FieldValue): void;
  save(): Promise<void>;
}

/** The node a read or a save belongs to, and its generation: a new object per generation. */
interface Generation {
  node: string | null;
  driveKey: string | null;
}

/** The inspector of `node` on `domain`, or nothing (`null`). */
export function useInspector(
  domain: DomainVm | null,
  node: string | null,
  tick: RiverTick,
): Inspector {
  const client = useMemo<CoreClient>(() => coreClient(), []);
  const [state, setState] = useState<InspectorState>(IDLE);
  const latest = useRef(state);
  latest.current = state;
  const seq = useRef(0);
  const domainKey = domain === null ? null : `${domain.server} ${domain.domain}`;
  const generation = useRef<Generation>({ node: null, driveKey: null });
  /** Whether any read since the last one applied was for a tick naming this node. */
  const touchedSince = useRef(false);

  /** Read `of`'s model; `touched` says a watch tick named this node (tags' saved values end). */
  const read = useCallback(
    async (touched: boolean, of: Generation) => {
      const id = of.node;
      if (domain === null || id === null || of !== generation.current) return;
      // A read that touched the node and is overtaken still counts for the one that lands.
      touchedSince.current ||= touched;
      seq.current += 1;
      const mine = seq.current;
      try {
        const model = await client.call("graph.view_node", {
          node: id,
          target: { server: domain.server, domain: domain.domain },
        });
        if (mine !== seq.current || of !== generation.current) return;
        const touchedAny = touchedSince.current;
        touchedSince.current = false;
        setState((s) => {
          // A saved field stays over the accepted value while its edit is pending.
          const saved: InspectorState["saved"] = {};
          for (const [field, entry] of Object.entries(s.saved) as [FieldId, Saved][]) {
            const key = pendingKey(field);
            if (key === null ? !touchedAny : waiting(model, key)) saved[field] = entry;
          }
          return { ...s, driveKey: of.driveKey, status: "ready", model, error: null, saved };
        });
      } catch (error) {
        if (mine !== seq.current || of !== generation.current) return;
        // Only an unknown node is gone; any other refusal (an operation not served yet) is a
        // failure with Retry.
        const gone = isCoreError(error) && GONE_REASONS.has(error.reason);
        setState((s) =>
          gone
            ? {
                ...s,
                driveKey: null,
                status: "gone",
                model: null,
                editing: false,
                error: GONE_SENTENCE,
              }
            : {
                ...s,
                status: s.model === null ? "failed" : "ready",
                error: sentenceOf(error, "keeper could not read this node."),
              },
        );
      }
    },
    [client, domain],
  );

  // A new node (or the panel back on the same one): a new generation, nothing of the old kept.
  useEffect(() => {
    const of: Generation = { node, driveKey: domainKey };
    generation.current = of;
    touchedSince.current = false;
    setState(node === null ? IDLE : { ...IDLE, node, status: "loading" });
    void read(false, of);
    return () => {
      // The panel closed: what it was still saving stops with it, as on another node.
      generation.current = { node: null, driveKey: null };
    };
  }, [node, domainKey, read]);

  // Every watch tick re-reads in place; an edit in progress keeps its draft. A tick touches this
  // node when it names it, or says `more` changed than it names.
  const lastTick = useRef(tick.seq);
  useEffect(() => {
    if (tick.seq === lastTick.current) return;
    // Every tick since the last one seen (several can land in one render); more than are kept
    // counts as touching.
    const missed = tick.seq - lastTick.current;
    lastTick.current = tick.seq;
    const events = missed > tick.recent.length ? null : tick.recent.slice(-missed);
    const touched =
      node !== null &&
      (events === null || events.some((event) => event.changed.includes(node) || event.more));
    void read(touched, generation.current);
  }, [tick.seq, tick.recent, node, read]);

  const shown = useMemo<Draft | null>(() => {
    if (state.editing && state.draft !== null) return state.draft;
    if (state.model === null) return null;
    let draft = draftOf(state.model);
    for (const [field, entry] of Object.entries(state.saved) as [FieldId, Saved][]) {
      draft = withField(draft, field, entry.value);
    }
    return draft;
  }, [state.editing, state.draft, state.model, state.saved]);

  const save = useCallback(async () => {
    const now = latest.current;
    const of = generation.current;
    if (domain === null || now.node === null || now.model === null) return;
    if (now.draft === null || now.base === null || now.saving) return;
    const target = { server: domain.server, domain: domain.domain };
    const id = now.node;
    const { draft, model } = now;
    let base = now.base;
    const changed = fieldsOf(draft).filter(
      (field) =>
        editableField(model, field) && !same(fieldValue(draft, field), fieldValue(base, field)),
    );
    setState((s) => ({ ...s, saving: true, fieldErrors: {}, saveError: null, proposed: [] }));
    const fieldErrors: InspectorState["fieldErrors"] = {};
    const saved: InspectorState["saved"] = {};
    const proposed: FieldId[] = [];
    let saveError: string | null = null;
    for (const field of changed) {
      let outcome: Verdict["kind"] = "kept";
      for (const edit of editsFor(id, field, base, draft, model)) {
        let verdict: Verdict;
        try {
          verdict = verdictOf(await client.call("graph.edit", { target, edit }));
        } catch (error) {
          saveError = sentenceOf(error, "keeper could not save this edit.");
          break;
        }
        // The panel moved on (another node, or folded and back): this save is no longer its own.
        if (of !== generation.current) return;
        if (verdict.kind === "refused") {
          outcome = "refused";
          fieldErrors[field] = verdict.sentence;
          break;
        }
        if (verdict.kind === "proposed") {
          outcome = "proposed";
          // A tag proposed moves the base too: a retry never proposes it again.
          if (field === "tags") base = withField(base, "tags", afterTagEdit(base.tags, edit));
        } else if (field === "tags") {
          // Each tag kept moves the base, so a retry never sends it again.
          base = withField(base, "tags", afterTagEdit(base.tags, edit));
          saved.tags = { value: base.tags };
        }
      }
      if (saveError !== null) break;
      if (outcome === "kept") {
        // As written: a status saved as "  " is no status ("None"), never blanks.
        saved[field] = { value: trimmed(fieldValue(draft, field)) };
        base = withField(base, field, trimmed(fieldValue(draft, field)));
      } else if (outcome === "proposed") {
        proposed.push(field);
      }
    }
    if (of !== generation.current) return;
    const done = saveError === null && Object.keys(fieldErrors).length === 0;
    setState((s) => {
      // A proposed field reads its accepted value again (E02-REQ-31).
      let kept = s.draft ?? draft;
      for (const field of proposed) kept = withField(kept, field, fieldValue(base, field));
      return {
        ...s,
        saving: false,
        editing: !done,
        draft: done ? null : kept,
        base: done ? null : base,
        fieldErrors,
        saveError,
        saved: { ...s.saved, ...saved },
        proposed,
      };
    });
    // The queue's answer is beside the replica's rows: read them back to see it pending, while
    // this generation is still the panel's.
    if (Object.keys(saved).length > 0 && of === generation.current) await read(false, of);
  }, [client, domain, read]);

  return {
    ...state,
    shown,
    changedElsewhere: (field) => {
      if (!state.editing || state.model === null || state.base === null) return null;
      if (state.saved[field] !== undefined) return null;
      const model = draftOf(state.model);
      const now = fieldValue(model, field);
      return same(now, fieldValue(state.base, field)) ? null : now;
    },
    retry: () => {
      setState((s) => (s.model === null ? { ...s, status: "loading", error: null } : s));
      void read(false, generation.current);
    },
    edit: () =>
      setState((s) => {
        if (s.model === null || shown === null) return s;
        return {
          ...s,
          editing: true,
          draft: shown,
          base: shown,
          fieldErrors: {},
          saveError: null,
          proposed: [],
        };
      }),
    cancel: () =>
      setState((s) => ({
        ...s,
        editing: false,
        draft: null,
        base: null,
        fieldErrors: {},
        saveError: null,
      })),
    change: (field, value) =>
      setState((s) =>
        s.draft === null || s.saving ? s : { ...s, draft: withField(s.draft, field, value) },
      ),
    save,
  };
}
