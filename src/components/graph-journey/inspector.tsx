/**
 * The Inspector, the left panel beside the river (journey E02-REQ-23 … E02-REQ-26, E02-REQ-31;
 * riverlight 04/05, river A03 04): the inspected node's properties from `graph.view_node` — Parent,
 * Type, Date, Priority, Status, Tags, every other property, Source — each locked one with its
 * reason on hover and focus; Edit, Save and Cancel through `graph.edit`; incoming links with Show
 * and Hide on the map; a collection's View section (display, rows, sort). Every string a node
 * supplies is React text, never markup or a link (INV-12). Agents draw only in the empty slot at
 * its foot (RJ/AD-7, journey E03).
 */
import {
  CircleCheck,
  FileText,
  FolderOpen,
  Info,
  Link2,
  Lock,
  PanelLeftClose,
  Pencil,
  X,
} from "lucide-react";
import { type ReactNode, useEffect, useId, useRef, useState } from "react";
import type { NodeRefResolver } from "@/components/a2ui/node-ref-context";
import type {
  GraphInspectorPropertyVm,
  GraphRiverLinkVm,
  GraphRiverPriority,
  GraphStoneMode,
  GraphViewNodeOutput,
} from "@/lib/core/gen/operations";
import { JOURNEY_INSPECTOR_AGENT_SLOT } from "@/lib/stores/a2ui-slots";
import { cn } from "@/lib/utils";
import { AgentSlot } from "./agent-slot";
import { longDate, PRIORITY_LABEL } from "./layout";
import { LINKS_TO } from "./river-edges";
import {
  anyPending,
  type Draft,
  type FieldId,
  type Inspector as InspectorModel,
  LOCATOR_KEY,
  otherProperties,
  PROPOSED_SENTENCE,
  pendingMark,
  propertyOf,
  SAVED_SENTENCE,
  statusLock,
} from "./use-inspector";

/** The lock reason Type and Date show: the server writes both (E02-REQ-24). */
export const SERVER_LOCK = "Set by the server.";

const PRIORITIES: GraphRiverPriority[] = ["high", "normal", "low"];
const MODES: { id: GraphStoneMode; label: string }[] = [
  { id: "title", label: "Title only" },
  { id: "names", label: "A few names" },
  { id: "records", label: "Ordered records" },
];
const SORTS = [
  { id: "order", label: "Drive order" },
  { id: "date", label: "Date" },
  { id: "title", label: "Title" },
];

/** A lock with its reason: the reason on hover (`title`) and as the icon's focusable description. */
function LockMark({ reason }: { reason: string }) {
  const id = useId();
  return (
    <span className="journey-lock-wrap">
      <span
        // biome-ignore lint/a11y/noNoninteractiveTabindex: the lock's reason is read on focus (EXPERIENCE.md › Flow D step 1); the icon is its only anchor.
        tabIndex={0}
        role="img"
        aria-label="Locked"
        aria-describedby={id}
        title={reason}
        className="journey-lock"
      >
        <Lock className="size-3" aria-hidden />
      </span>
      <span id={id} role="tooltip" className="journey-lock-reason">
        {reason}
      </span>
    </span>
  );
}

function ProposedChip() {
  return <span className="journey-proposed">Proposed</span>;
}

/** The model's own mark on a field a queued edit waits on (`ui.rs`: "setting", "removing"). */
function PendingChip({ pending }: { pending: string }) {
  return (
    <span className="journey-proposed" data-pending={pending}>
      {pending === "removing" ? "Removing · syncing" : "Syncing"}
    </span>
  );
}

interface FieldProps {
  label: string;
  field?: FieldId;
  inspector: InspectorModel;
  lock?: string | null;
  children: ReactNode;
}

/** One property row: its label, its value or control, then any note under it. */
function Field({ label, field, inspector, lock, children }: FieldProps) {
  const error = field === undefined ? undefined : inspector.fieldErrors[field];
  const elsewhere = field === undefined ? null : inspector.changedElsewhere(field);
  const proposed = field !== undefined && inspector.proposed.includes(field);
  const pending = field === undefined ? null : pendingMark(inspector.model, field);
  return (
    <div className="journey-field" data-field={field ?? label.toLowerCase()}>
      <dt>{label}</dt>
      <dd>
        <span className="journey-field-value">
          {children}
          {lock != null && <LockMark reason={lock} />}
          {proposed && <ProposedChip />}
          {pending !== null && <PendingChip pending={pending} />}
        </span>
        {elsewhere !== null && (
          <span className="journey-field-note">
            Changed elsewhere · now “{written(elsewhere, field)}”
          </span>
        )}
        {error !== undefined && (
          <span className="journey-field-error" role="alert">
            {error}
          </span>
        )}
      </dd>
    </div>
  );
}

/**
 * A field's value as words, for "Changed elsewhere · now “X”" and a property's value: only the
 * priority field reads a band's label; every other string is the node's own, literal (INV-12).
 */
function written(value: unknown, field?: FieldId): string {
  if (Array.isArray(value)) return value.map((tag) => `#${String(tag)}`).join(" ");
  if (typeof value === "string") {
    return field === "priority" && (value === "high" || value === "normal" || value === "low")
      ? PRIORITY_LABEL[value]
      : value;
  }
  if (typeof value === "boolean") return value ? "Yes" : "No";
  if (typeof value === "object" && value !== null) {
    const view = value as { mode?: string; rows?: number; sort?: string };
    return [view.mode, view.rows, view.sort].filter((v) => v !== undefined).join(" · ");
  }
  return String(value ?? "");
}

function TagsEditor({
  tags,
  disabled,
  onChange,
}: {
  tags: readonly string[];
  disabled: boolean;
  onChange(tags: string[]): void;
}) {
  const [text, setText] = useState("");
  const add = () => {
    const tag = text.trim().replace(/^#/, "");
    if (tag !== "" && !tags.includes(tag)) onChange([...tags, tag]);
    setText("");
  };
  return (
    <span className="journey-tags">
      {tags.map((tag) => (
        <span key={tag} className="journey-tag">
          #{tag}
          <button
            type="button"
            className="journey-tag-remove"
            aria-label={`Remove tag ${tag}`}
            disabled={disabled}
            onClick={() => onChange(tags.filter((t) => t !== tag))}
          >
            <X className="size-3" aria-hidden />
          </button>
        </span>
      ))}
      <input
        className="journey-input journey-tag-input"
        aria-label="Add tag"
        placeholder="Add tag"
        disabled={disabled}
        value={text}
        onChange={(event) => setText(event.target.value)}
        onKeyDown={(event) => {
          if (event.key === "Enter") {
            event.preventDefault();
            add();
          }
        }}
      />
    </span>
  );
}

function Tags({ tags }: { tags: readonly string[] }) {
  if (tags.length === 0) return <span className="journey-muted">None</span>;
  return (
    <span className="journey-tags">
      {tags.map((tag) => (
        <span key={tag} className="journey-tag">
          #{tag}
        </span>
      ))}
    </span>
  );
}

/** Another property: its control while editing one a person may change, else its value. */
function OtherProperty({
  property,
  inspector,
  shown,
}: {
  property: GraphInspectorPropertyVm;
  inspector: InspectorModel;
  shown: Draft;
}) {
  const field: FieldId = `property:${property.key}`;
  const value = shown.properties.get(property.key);
  const editing = inspector.editing && property.editable;
  const lock = property.editable ? null : (property.reason ?? "Not editable here.");
  return (
    <Field label={property.key} field={field} inspector={inspector} lock={lock}>
      {editing && typeof value === "boolean" ? (
        <input
          type="checkbox"
          aria-label={property.key}
          disabled={inspector.saving}
          checked={value}
          onChange={(event) => inspector.change(field, event.target.checked)}
        />
      ) : editing ? (
        <input
          className="journey-input"
          aria-label={property.key}
          inputMode={property.kind === "number" ? "decimal" : undefined}
          disabled={inspector.saving}
          value={typeof value === "string" ? value : ""}
          onChange={(event) => inspector.change(field, event.target.value)}
        />
      ) : (
        <span className="journey-value">
          {value === undefined ? property.display : written(value)}
        </span>
      )}
    </Field>
  );
}

function ViewSection({ inspector, shown }: { inspector: InspectorModel; shown: Draft }) {
  const view = shown.view;
  const legend = useId();
  if (view === null) return null;
  const set = (next: Partial<typeof view>) => inspector.change("view", { ...view, ...next });
  const error = inspector.fieldErrors.view;
  const elsewhere = inspector.changedElsewhere("view");
  return (
    <section className="journey-panel-section" aria-labelledby={legend}>
      <h4 id={legend} className="journey-panel-heading">
        View
        {inspector.proposed.includes("view") && <ProposedChip />}
        {pendingMark(inspector.model, "view") !== null && (
          <PendingChip pending={pendingMark(inspector.model, "view") ?? ""} />
        )}
      </h4>
      {inspector.editing ? (
        <>
          <fieldset className="journey-modes">
            <legend className="journey-label-small">Display</legend>
            {MODES.map((mode) => (
              <label key={mode.id} className="journey-mode">
                <input
                  type="radio"
                  name={`${legend}-mode`}
                  checked={view.mode === mode.id}
                  disabled={inspector.saving}
                  onChange={() => set({ mode: mode.id })}
                />
                {mode.label}
              </label>
            ))}
          </fieldset>
          <label className="journey-select-row">
            Rows
            <select
              className="journey-input"
              value={view.rows}
              disabled={inspector.saving}
              onChange={(event) => set({ rows: Number(event.target.value) })}
            >
              {[1, 2, 3, 4, 5, 6, 7, 8].map((n) => (
                <option key={n} value={n}>
                  {n}
                </option>
              ))}
            </select>
          </label>
          <label className="journey-select-row">
            Sort
            <select
              className="journey-input"
              value={view.sort}
              disabled={inspector.saving}
              onChange={(event) => set({ sort: event.target.value })}
            >
              {SORTS.map((sort) => (
                <option key={sort.id} value={sort.id}>
                  {sort.id === "order" ? sort.label : `Priority, then ${sort.label.toLowerCase()}`}
                </option>
              ))}
              {!SORTS.some((sort) => sort.id === view.sort) && (
                <option value={view.sort}>{view.sort}</option>
              )}
            </select>
          </label>
        </>
      ) : (
        <dl className="journey-fields">
          <div className="journey-field">
            <dt>Display</dt>
            <dd>{MODES.find((mode) => mode.id === view.mode)?.label ?? view.mode}</dd>
          </div>
          <div className="journey-field">
            <dt>Rows</dt>
            <dd>{view.rows}</dd>
          </div>
          <div className="journey-field">
            <dt>Sort</dt>
            <dd>{SORTS.find((sort) => sort.id === view.sort)?.label ?? view.sort}</dd>
          </div>
        </dl>
      )}
      {elsewhere !== null && (
        <p className="journey-field-note">Changed elsewhere · now “{written(elsewhere, "view")}”</p>
      )}
      {error !== undefined && (
        <p className="journey-field-error" role="alert">
          {error}
        </p>
      )}
    </section>
  );
}

function IncomingSection({
  model,
  shownOnMap,
  onToggle,
  onOpen,
}: {
  model: GraphViewNodeOutput;
  shownOnMap: boolean;
  onToggle(): void;
  onOpen(link: GraphRiverLinkVm): void;
}) {
  const heading = useId();
  const links = model.incoming;
  // A source with no collection here is held by a domain this device does not hold: counted only.
  const elsewhere = links.filter((link) => link.collection == null).length;
  const drawable = links.some((link) => link.relation === LINKS_TO && link.collection != null);
  return (
    <section className="journey-panel-section" aria-labelledby={heading}>
      <div className="journey-panel-row">
        <h4 id={heading} className="journey-panel-heading">
          Incoming links <span className="journey-count">{model.incoming_total}</span>
        </h4>
        {(drawable || shownOnMap) && (
          <button type="button" className="journey-text-button" onClick={onToggle}>
            {shownOnMap ? (
              <>
                <CircleCheck className="size-3.5" aria-hidden /> Hide incoming
              </>
            ) : (
              <>
                <Link2 className="size-3.5" aria-hidden /> Show
              </>
            )}
          </button>
        )}
      </div>
      {links.length === 0 ? (
        <p className="journey-muted">Nothing links here.</p>
      ) : (
        <ul className="journey-links" aria-label="Incoming links">
          {links
            .filter((link) => link.collection != null)
            .map((link) => (
              <li key={link.edge_id}>
                <button type="button" className="journey-link" onClick={() => onOpen(link)}>
                  <FileText className="journey-link-icon" aria-hidden />
                  <span className="journey-link-text">
                    <span className="journey-link-title">{link.source.title}</span>
                    <span className="journey-link-sub">{link.collection?.title}</span>
                  </span>
                </button>
              </li>
            ))}
        </ul>
      )}
      {elsewhere > 0 && (
        <p className="journey-muted">{elsewhere} more from a domain not on this device</p>
      )}
    </section>
  );
}

/** Which control takes focus once the one pressed is gone. */
type FocusWanted = "save" | "edit" | "after-save" | "saving" | null;

export interface InspectorProps {
  inspector: InspectorModel;
  /** Whether the inspected node's incoming links are drawn on the map. */
  incomingShown: boolean;
  onToggleIncoming(): void;
  /** Travel to a link's source, in its collection. */
  onOpenLink(link: GraphRiverLinkVm): void;
  onFold(): void;
  /**
   * keeper's resolver of the node links an agent surface in the inspector's slot names (RJ/AD-7);
   * the slot stays empty without one.
   */
  agentResolver?: NodeRefResolver;
}

export function Inspector(props: InspectorProps) {
  const { inspector, incomingShown } = props;
  const { model, shown } = inspector;
  const heading = useId();
  const panel = useRef<HTMLElement>(null);
  // Edit, Save and Cancel unmount the button pressed: focus moves to the one that takes its place
  // — Save once editing, Edit once not, and after a save the one its outcome leaves — whatever
  // other renders land in between.
  const restoreFocus = useRef<FocusWanted>(null);
  // Another node: what was pressed for the old one never moves focus later.
  // biome-ignore lint/correctness/useExhaustiveDependencies: only a new node clears it.
  useEffect(() => {
    restoreFocus.current = null;
  }, [inspector.node]);
  useEffect(() => {
    const wanted = restoreFocus.current;
    if (wanted === null) return;
    let target: string;
    if (wanted === "after-save") {
      if (inspector.saving) {
        restoreFocus.current = "saving";
        return;
      }
      // A save with nothing to send starts and ends in one render: it is over already.
      if (inspector.editing) return;
      target = "[data-edit]";
    } else if (wanted === "saving") {
      if (inspector.saving) return;
      target = inspector.editing ? "[data-save]" : "[data-edit]";
    } else if (wanted === "save") {
      if (!inspector.editing) return;
      target = "[data-save]";
    } else {
      if (inspector.editing) return;
      target = "[data-edit]";
    }
    const element = panel.current?.querySelector<HTMLElement>(target);
    if (element == null) return;
    restoreFocus.current = null;
    element.focus();
  });
  const locator = model === null ? undefined : propertyOf(model, LOCATOR_KEY);
  // Syncing while this panel shows a saved value, or the model marks any edit still queued.
  const syncing = Object.keys(inspector.saved).length > 0 || anyPending(model);
  const subtitle =
    model === null
      ? ""
      : [model.node.kind, model.locator?.format == null ? null : capital(model.locator.format)]
          .filter((part) => part !== null)
          .join(" · ");
  return (
    <aside ref={panel} className="journey-panel journey-panel-left" aria-labelledby={heading}>
      <header className="journey-panel-header">
        <h2 id={heading} className="journey-panel-title">
          <Info className="size-4" aria-hidden /> Inspector
        </h2>
        <button
          type="button"
          className="journey-icon-button"
          aria-label="Fold inspector"
          data-fold
          onClick={props.onFold}
        >
          <PanelLeftClose className="size-4" aria-hidden />
        </button>
      </header>
      <div className="journey-panel-body">
        {inspector.status === "loading" && <p className="journey-muted">Reading this node…</p>}
        {inspector.error !== null && (
          <div className="journey-panel-error" role="alert">
            <p>{inspector.error}</p>
            {inspector.status !== "gone" && (
              <button type="button" className="journey-text-button" onClick={inspector.retry}>
                Retry
              </button>
            )}
          </div>
        )}
        {model !== null && shown !== null && (
          <>
            <div className="journey-node">
              <span className="journey-node-icon" aria-hidden>
                {model.node.kind === "Collection" ? (
                  <FolderOpen className="size-5" />
                ) : (
                  <FileText className="size-5" />
                )}
              </span>
              <div className="min-w-0">
                <h3 className="journey-node-title">{model.node.title}</h3>
                <p className="journey-node-sub">{subtitle}</p>
              </div>
            </div>
            {model.read_only_reason != null && (
              <p className="journey-muted">{model.read_only_reason}</p>
            )}
            {model.queue_sentence != null && (
              <p className="journey-muted">{model.queue_sentence}</p>
            )}
            <section className="journey-panel-section" aria-label="Properties">
              <div className="journey-panel-row">
                <h4 className="journey-panel-heading">Properties</h4>
                {!inspector.editing && model.editable && (
                  <button
                    type="button"
                    className="journey-text-button"
                    data-edit
                    onClick={() => {
                      restoreFocus.current = "save";
                      inspector.edit();
                    }}
                  >
                    <Pencil className="size-3.5" aria-hidden /> Edit
                  </button>
                )}
              </div>
              <dl className="journey-fields">
                {model.parent != null && (
                  <Field label="Parent" inspector={inspector} lock={model.parent_lock}>
                    <span className="journey-value">{model.parent.title}</span>
                  </Field>
                )}
                <Field label="Type" inspector={inspector} lock={SERVER_LOCK}>
                  <span className="journey-value">{model.node.kind}</span>
                </Field>
                {model.node.date != null && (
                  <Field label="Date" inspector={inspector} lock={SERVER_LOCK}>
                    <span className="journey-value">{longDate(model.node.date)}</span>
                  </Field>
                )}
                <Field label="Priority" field="priority" inspector={inspector}>
                  {inspector.editing ? (
                    <select
                      className="journey-input"
                      aria-label="Priority"
                      disabled={inspector.saving}
                      value={shown.priority}
                      onChange={(event) =>
                        inspector.change("priority", event.target.value as GraphRiverPriority)
                      }
                    >
                      {PRIORITIES.map((band) => (
                        <option key={band} value={band}>
                          {PRIORITY_LABEL[band]}
                        </option>
                      ))}
                    </select>
                  ) : (
                    <span className="journey-value">
                      <span className="journey-dot" data-band={shown.priority} aria-hidden />
                      {PRIORITY_LABEL[shown.priority]}
                    </span>
                  )}
                </Field>
                <Field label="Status" field="status" inspector={inspector} lock={statusLock(model)}>
                  {inspector.editing && statusLock(model) === null ? (
                    <input
                      className="journey-input"
                      aria-label="Status"
                      disabled={inspector.saving}
                      value={shown.status}
                      onChange={(event) => inspector.change("status", event.target.value)}
                    />
                  ) : shown.status === "" ? (
                    <span className="journey-muted">None</span>
                  ) : (
                    <span className="journey-chip-value">{shown.status}</span>
                  )}
                </Field>
                <Field label="Tags" field="tags" inspector={inspector}>
                  {inspector.editing ? (
                    <TagsEditor
                      tags={shown.tags}
                      disabled={inspector.saving}
                      onChange={(tags) => inspector.change("tags", tags)}
                    />
                  ) : (
                    <Tags tags={shown.tags} />
                  )}
                </Field>
                {otherProperties(model).map((property) => (
                  <OtherProperty
                    key={property.key}
                    property={property}
                    inspector={inspector}
                    shown={shown}
                  />
                ))}
              </dl>
            </section>
            {model.locator?.locator != null && (
              <section className="journey-panel-section" aria-label="Source">
                <div className="journey-panel-row">
                  <h4 className="journey-panel-heading">Source</h4>
                  <LockMark reason={locator?.reason ?? "Names the file this node stands for."} />
                </div>
                <p className="journey-source">{model.locator.locator}</p>
              </section>
            )}
            <ViewSection inspector={inspector} shown={shown} />
            <IncomingSection
              model={model}
              shownOnMap={incomingShown}
              onToggle={props.onToggleIncoming}
              onOpen={props.onOpenLink}
            />
          </>
        )}
        <div className="journey-agent-slot" data-slot={JOURNEY_INSPECTOR_AGENT_SLOT}>
          {props.agentResolver !== undefined && (
            <AgentSlot slot={JOURNEY_INSPECTOR_AGENT_SLOT} resolver={props.agentResolver} />
          )}
        </div>
      </div>
      {(inspector.editing ||
        inspector.saveError !== null ||
        syncing ||
        inspector.proposed.length > 0) && (
        <footer className="journey-panel-foot">
          {syncing && (
            <p className="journey-muted" role="status">
              {SAVED_SENTENCE}
            </p>
          )}
          {inspector.proposed.length > 0 && !inspector.editing && (
            <p className="journey-muted" role="status">
              {PROPOSED_SENTENCE}
            </p>
          )}
          {inspector.saveError !== null && (
            <p className="journey-field-error" role="alert">
              {inspector.saveError}
            </p>
          )}
          {inspector.editing && (
            <div className="journey-panel-actions">
              <button
                type="button"
                className={cn("journey-button", "journey-button-primary")}
                disabled={inspector.saving}
                data-save
                onClick={() => {
                  restoreFocus.current = "after-save";
                  void inspector.save();
                }}
              >
                Save
              </button>
              <button
                type="button"
                className="journey-button"
                disabled={inspector.saving}
                onClick={() => {
                  restoreFocus.current = "edit";
                  inspector.cancel();
                }}
              >
                Cancel
              </button>
            </div>
          )}
        </footer>
      )}
    </aside>
  );
}

function capital(text: string): string {
  return text.length === 0 ? text : `${text[0].toUpperCase()}${text.slice(1)}`;
}
