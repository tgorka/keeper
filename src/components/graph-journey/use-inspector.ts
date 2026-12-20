/**
 * The inspector's data (journey E02-REQ-23 … E02-REQ-25, E02-REQ-31; RJ/AD-3, INV-12): one node's
 * model from `graph.view_node`, re-read on every `graph.watch` tick, and the person's edits through
 * `graph.edit` — one call per changed field (one per tag), in order — all through `CoreClient`.
 *
 * **Pending is never accepted** (`keeper-graph` `ui.rs`). The model shows the replica's accepted
 * values with a `pending` mark beside a property an edit waits on; the inspector never merges the
 * two. A saved edit is shown over the accepted value ("Saved on this device · syncing") until a
 * re-read reports its property no longer pending — tags carry no such mark, so theirs lasts until
 * a watch tick names this node. The model's own `pending` mark is shown on its field too, so a
 * queued edit stays visible after the panel forgets what it saved. A door that only proposes (the
 * Web UI, KD/AD-10) answers `graph.propose`'s `{ok, …}` without `kept`: nothing is shown over the
 * accepted values, which keep a "Proposed" chip.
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
import type { RiverTick } from "./use-river";

/** The keys the inspector shows as its fixed rows, never again among the other properties. */
export const STATUS_KEY = "okf:status";
export const IMPORTANCE_KEY = "okf:importance";
export const EXTRA_KEY = "okf:extra";
export const LOCATOR_KEY = "$locator";
const FIXED = new Set([STATUS_KEY, IMPORTANCE_KEY, EXTRA_KEY, LOCATOR_KEY]);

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
  /** Every other editable property, as text (a number's digits) or a boolean. */
  properties: Record<string, string | boolean>;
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
  const properties: Record<string, string | boolean> = {};
  for (const p of otherProperties(model)) {
    if (!p.editable) continue;
    properties[p.key] = p.kind === "boolean" ? p.value === true : p.display;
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

export function fieldValue(draft: Draft, field: FieldId): FieldValue {
  if (field.startsWith("property:")) return draft.properties[field.slice("property:".length)];
  return draft[field as Exclude<FieldId, `property:${string}`>];
}

function withField(draft: Draft, field: FieldId, value: FieldValue): Draft {
  if (field.startsWith("property:")) {
    const key = field.slice("property:".length);
    const properties = { ...draft.properties };
    if (value === undefined) delete properties[key];
    else properties[key] = value as string | boolean;
    return { ...draft, properties };
  }
  return { ...draft, [field]: value };
}

const same = (a: FieldValue, b: FieldValue) => JSON.stringify(a) === JSON.stringify(b);

function fieldsOf(draft: Draft): FieldId[] {
  return [
    "priority",
    "status",
    "tags",
    ...(draft.view === null ? [] : (["view"] as FieldId[])),
    ...Object.keys(draft.properties).map((key): FieldId => `property:${key}`),
  ];
}

/** The property whose `pending` mark says a field's edit still waits; tags have none. */
export function pendingKey(field: FieldId): string | null {
  switch (field) {
    case "priority":
      return IMPORTANCE_KEY;
    case "status":
      return STATUS_KEY;
    case "view":
      return EXTRA_KEY;
    case "tags":
      return null;
    default:
      return field.slice("property:".length);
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
    case "status":
      return to.status.trim() === ""
        ? [{ kind: "remove_property", node_id: node, key: STATUS_KEY }]
        : [
            {
              kind: "set_property",
              node_id: node,
              key: STATUS_KEY,
              value: { kind: "text", value: to.status.trim() },
            },
          ];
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
      return to.view === null ? [] : [{ kind: "set_view", node_id: node, ...to.view }];
    default: {
      const key = field.slice("property:".length);
      const value = to.properties[key];
      const kind = propertyOf(model, key)?.kind;
      if (value === undefined) return [];
      if (typeof value === "boolean") {
        return [{ kind: "set_property", node_id: node, key, value: { kind: "boolean", value } }];
      }
      if (value.trim() === "") return [{ kind: "remove_property", node_id: node, key }];
      const input: GraphValueInput =
        kind === "number" ? { kind: "number", value: value.trim() } : { kind: "text", value };
      return [{ kind: "set_property", node_id: node, key, value: input }];
    }
  }
}

/** A `graph.edit` answer as the person's door or a proposing door words it. */
interface EditAnswer {
  ok?: unknown;
  kept?: unknown;
  sentence?: unknown;
  detail?: unknown;
}

/** The sentence a failed read or call shows. */
export function sentenceOf(error: unknown, fallback: string): string {
  if (isCoreError(error) && error.message.trim() !== "") return error.message;
  return fallback;
}

/** A saved field shown over the accepted value until it is no longer pending. */
interface Saved {
  value: FieldValue;
}

interface InspectorState {
  node: string | null;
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

  /** Read the model; `touched` says a watch tick named this node (tags' saved values end). */
  const read = useCallback(
    async (touched: boolean) => {
      if (domain === null || node === null) return;
      seq.current += 1;
      const mine = seq.current;
      try {
        const model = await client.call("graph.view_node", {
          node,
          target: { server: domain.server, domain: domain.domain },
        });
        if (mine !== seq.current) return;
        setState((s) => {
          if (s.node !== node) return s;
          // A saved field stays over the accepted value while its edit is pending.
          const saved: InspectorState["saved"] = {};
          for (const [field, entry] of Object.entries(s.saved) as [FieldId, Saved][]) {
            const key = pendingKey(field);
            if (key === null ? !touched : waiting(model, key)) saved[field] = entry;
          }
          return { ...s, status: "ready", model, error: null, saved };
        });
      } catch (error) {
        if (mine !== seq.current) return;
        // Only an unknown node is gone; any other refusal (an operation not served yet) is a
        // failure with Retry.
        const gone = isCoreError(error) && GONE_REASONS.has(error.reason);
        setState((s) =>
          s.node !== node
            ? s
            : gone
              ? { ...s, status: "gone", model: null, editing: false, error: GONE_SENTENCE }
              : {
                  ...s,
                  status: s.model === null ? "failed" : "ready",
                  error: sentenceOf(error, "keeper could not read this node."),
                },
        );
      }
    },
    [client, domain, node],
  );

  // A new node: forget the old one's model and edits, then read it.
  useEffect(() => {
    seq.current += 1;
    setState(node === null ? IDLE : { ...IDLE, node, status: "loading" });
    void read(false);
  }, [node, read]);

  // Every watch tick re-reads in place; an edit in progress keeps its draft. A tick touches this
  // node when it names it, or names nothing with `more` (everything is to be re-read).
  const lastTick = useRef(tick.seq);
  useEffect(() => {
    if (tick.seq === lastTick.current) return;
    lastTick.current = tick.seq;
    const event = tick.event;
    const touched =
      event !== null &&
      node !== null &&
      (event.changed.includes(node) || (event.more && event.changed.length === 0));
    void read(touched);
  }, [tick.seq, tick.event, node, read]);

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
    if (domain === null || now.node === null || now.model === null) return;
    if (now.draft === null || now.base === null || now.saving) return;
    const target = { server: domain.server, domain: domain.domain };
    const id = now.node;
    const { draft, model } = now;
    let base = now.base;
    const changed = fieldsOf(draft).filter(
      (field) => !same(fieldValue(draft, field), fieldValue(base, field)),
    );
    setState((s) => ({ ...s, saving: true, fieldErrors: {}, saveError: null, proposed: [] }));
    const fieldErrors: InspectorState["fieldErrors"] = {};
    const saved: InspectorState["saved"] = {};
    const proposed: FieldId[] = [];
    let saveError: string | null = null;
    for (const field of changed) {
      let outcome: "kept" | "proposed" | "refused" = "kept";
      for (const edit of editsFor(id, field, base, draft, model)) {
        try {
          const answer = (await client.call("graph.edit", { target, edit })) as EditAnswer;
          const words = typeof answer.sentence === "string" ? answer.sentence : answer.detail;
          if (answer.ok !== true) {
            outcome = "refused";
            fieldErrors[field] =
              typeof words === "string" && words.trim() !== ""
                ? words
                : "keeper did not keep this.";
            break;
          }
          if (typeof answer.kept !== "boolean") outcome = "proposed";
        } catch (error) {
          saveError = sentenceOf(error, "keeper could not save this edit.");
          break;
        }
      }
      if (saveError !== null) break;
      if (outcome === "kept") {
        saved[field] = { value: fieldValue(draft, field) };
        base = withField(base, field, fieldValue(draft, field));
      } else if (outcome === "proposed") {
        proposed.push(field);
      }
    }
    const done = saveError === null && Object.keys(fieldErrors).length === 0;
    setState((s) => {
      if (s.node !== id) return s;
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
    // The queue's answer is beside the replica's rows: read them back to see it pending.
    if (Object.keys(saved).length > 0) await read(false);
  }, [client, domain, read]);

  return {
    ...state,
    shown,
    changedElsewhere: (field) => {
      if (!state.editing || state.model === null || state.base === null) return null;
      if (state.saved[field] !== undefined) return null;
      const now = fieldValue(draftOf(state.model), field);
      return same(now, fieldValue(state.base, field)) ? null : now;
    },
    retry: () => {
      setState((s) => (s.model === null ? { ...s, status: "loading", error: null } : s));
      void read(false);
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
      setState((s) => (s.draft === null ? s : { ...s, draft: withField(s.draft, field, value) })),
    save,
  };
}
