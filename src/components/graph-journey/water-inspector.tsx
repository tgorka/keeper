/**
 * The waterline inspector: over the lower water of the map while the person has it open,
 * showing the currently selected file's metadata or the current collection's metadata when no file
 * is selected. Prioritizes filled properties in its compact summary row and expands smoothly into
 * "All properties" (and inline Edit / Save / Cancel, locks, Source, View, Incoming links and
 * AgentSlot) without leaving the map.
 */
import {
  ArrowUpRight,
  ChevronDown,
  ChevronUp,
  CircleCheck,
  CornerDownRight,
  Database,
  ExternalLink,
  FilePlus,
  FileText,
  FolderOpen,
  FolderPlus,
  Info,
  Link2,
  Lock,
  MessageCirclePlus,
  MessageSquare,
  Pencil,
  ScrollText,
  ShieldAlert,
  TextCursorInput,
  Trash2,
  X,
} from "lucide-react";
import {
  type ComponentType,
  type ReactNode,
  type RefObject,
  useCallback,
  useContext,
  useEffect,
  useId,
  useImperativeHandle,
  useMemo,
  useRef,
  useState,
} from "react";
import type { NodeRefResolver } from "@/components/a2ui/node-ref-context";
import { PageIcon } from "@/components/keeperbook/river/page-mark";
import { SourceCard } from "@/components/viewers/source-card";
import { coreClient } from "@/lib/core";
import type {
  DomainVm,
  GraphInspectorPropertyVm,
  GraphRiverLinkVm,
  GraphRiverNodeVm,
  GraphRiverPriority,
  GraphRiverStoneVm,
  GraphStoneMode,
  GraphViewNodeOutput,
} from "@/lib/core/gen/operations";
import { logFailure } from "@/lib/failure";
import {
  conversationOriginNote,
  conversationRefOf,
  isOtherMachineConversation,
} from "@/lib/places/conversation-ref";
import { type OpenAddress, openInTab } from "@/lib/sources/open-source";
import type { SourcesPort } from "@/lib/sources/port";
import { JOURNEY_INSPECTOR_AGENT_SLOT } from "@/lib/stores/a2ui-slots";
import { cn } from "@/lib/utils";
import { AgentSlot } from "./agent-slot";
import {
  ABOUT_SECTION_TITLE,
  ASK_ABOUT,
  askAbout,
  askAboutHint,
  useCanAskAbout,
} from "./ask-about";
import { nextAskActionId } from "./ask-gate";
import type { AskDispatchHost } from "./ask-handoff";
import { type AskNodeResolution, resolveInspectorTarget } from "./ask-target";
import { driveKey, type FinderHit } from "./atlas";
import { DriveLookContext, DriveMark } from "./drive-marks";
import { countsLine, longDate, PRIORITY_LABEL } from "./layout";
import { openSavedConversation, resolveNodePromote } from "./node-companion-entries";
import { NodeTimes } from "./node-times";
import { factsPart, pageAt } from "./page-at";
import { CommandRow, type CommandRowProps } from "./places/command-row";
import { ASK_HANDOFF, usePressed } from "./pressed";
import { type PressedRowProps, usePressedRow } from "./pressed-row";
import { ReferenceLine } from "./reference-line";
import { LINKS_TO } from "./river-edges";
import { SaidMark } from "./said";
import type {
  AboutActivationToken,
  AboutNodeTarget,
  AboutOpenContext,
  AboutSectionProps,
  AskAttemptOptions,
  JourneyConversationShell,
  JourneyPromoteShell,
  PromoteTarget,
} from "./shell-port";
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
  useInspector,
} from "./use-inspector";
import type { RiverTick } from "./use-river";

const PRIORITIES: GraphRiverPriority[] = ["high", "normal", "low"];
const MODES: { id: GraphStoneMode; label: string }[] = [
  { id: "title", label: "Title only" },
  { id: "names", label: "A few names" },
  { id: "records", label: "Ordered records" },
];
const SORTS = [
  { id: "updated", label: "Updated" },
  { id: "date", label: "Date" },
  { id: "title", label: "Title" },
  { id: "order", label: "Order" },
];

const INTEGRITY_KEY = "okf:integrity";

/** Why a row the server sets carries a lock. */
const SERVER_LOCK = "Set by the server.";

function attachAboutFocusGuard(context?: AboutOpenContext) {
  const startActive = document.activeElement;
  const state = { blurred: false, focusMoved: false, modalOpen: false };
  const isModal = (node: EventTarget | null) =>
    node instanceof Element &&
    node.closest('[role="alertdialog"], [role="dialog"], [aria-modal="true"], dialog[open]') !==
      null;
  const onBlur = () => {
    state.blurred = true;
  };
  const onVis = () => {
    if (document.visibilityState !== "visible") state.blurred = true;
  };
  const onFocusIn = (event: FocusEvent) => {
    if (isModal(event.target)) {
      state.modalOpen = true;
      return;
    }
    if (!state.modalOpen && event.target !== startActive) state.focusMoved = true;
  };
  const onFocusOut = (event: FocusEvent) => {
    if (state.modalOpen) return;
    const next = event.relatedTarget;
    if (next !== null) {
      if (!isModal(next) && next !== startActive) state.focusMoved = true;
      return;
    }
    if (startActive?.isConnected && event.target === startActive) {
      state.focusMoved = true;
    }
  };
  window.addEventListener("blur", onBlur);
  document.addEventListener("visibilitychange", onVis);
  document.addEventListener("focusin", onFocusIn, true);
  document.addEventListener("focusout", onFocusOut, true);
  return {
    state,
    onModalFocus: (open: boolean) => {
      state.modalOpen = open;
      context?.onModalFocus?.(open);
    },
    detach: () => {
      window.removeEventListener("blur", onBlur);
      document.removeEventListener("visibilitychange", onVis);
      document.removeEventListener("focusin", onFocusIn, true);
      document.removeEventListener("focusout", onFocusOut, true);
    },
  };
}

function capital(text: string): string {
  return text.length === 0 ? text : `${text[0].toUpperCase()}${text.slice(1)}`;
}

function LockMark({ reason }: { reason: string }) {
  const id = useId();
  return (
    <span className="journey-lock-wrap">
      <span
        // biome-ignore lint/a11y/noNoninteractiveTabindex: lock reason is read on focus.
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

/** The band shown, with the priority's number as long as it is that band's: an edit has none yet. */
function PriorityValue({ node, band }: { node: GraphRiverNodeVm; band: GraphRiverPriority }) {
  const number = node.priority === band ? node.priority_number : null;
  return (
    <>
      <span className="journey-dot" data-band={band} aria-hidden />
      {PRIORITY_LABEL[band]}
      {number != null && (
        <span className="journey-water-quiet">{` ${String(number).padStart(2, "0")}`}</span>
      )}
    </>
  );
}

function ProposedChip() {
  return <span className="journey-proposed">Proposed</span>;
}

function PendingChip({ pending }: { pending: string }) {
  return (
    <span className="journey-proposed" data-pending={pending}>
      {pending === "removing" ? "Removing · syncing" : "Syncing"}
    </span>
  );
}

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

function WaterField({
  label,
  field,
  inspector,
  lock,
  wide,
  children,
}: {
  label: string;
  field?: FieldId;
  inspector: InspectorModel;
  lock?: string | null;
  wide?: boolean;
  children: ReactNode;
}) {
  const error = field === undefined ? undefined : inspector.fieldErrors[field];
  const elsewhere = field === undefined ? null : inspector.changedElsewhere(field);
  const proposed = field !== undefined && inspector.proposed.includes(field);
  const pending = field === undefined ? null : pendingMark(inspector.model, field);
  return (
    <div
      className={cn("journey-water-prop", wide && "journey-water-prop-wide")}
      data-field={field ?? label.toLowerCase()}
    >
      <dt>{label}</dt>
      <dd>
        <span className="journey-water-prop-val">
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

function WaterTagsEditor({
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
    <span className="journey-water-tags">
      {tags.map((tag) => (
        <span key={tag} className="journey-water-tag">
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

function WaterOtherProperty({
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
  const display = value === undefined ? property.display : written(value);
  const wide = !editing && display.length > 48;
  return (
    <WaterField label={property.key} field={field} inspector={inspector} lock={lock} wide={wide}>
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
        <span className="journey-value">{display}</span>
      )}
    </WaterField>
  );
}

/** What the node is, marked as on its stone when a model wrote it (D-72). */
function Description({ model, compact }: { model: GraphViewNodeOutput; compact?: boolean }) {
  return (
    <p className={cn("journey-water-prose", compact && "journey-water-prose-compact")}>
      {model.sentence != null && <SaidMark said={model.sentence} />}
      {model.description}
    </p>
  );
}

/** Whether the node stands for something outside keeper, by its locator's kind (D-83). */
const isOutside = (model: GraphViewNodeOutput) => model.node.source !== undefined;

/** Pick the richest summary detail for the right column of the waterline inspector. */
function SummaryHighlight({
  model,
  shown,
  onOpenLink,
  source,
}: {
  model: GraphViewNodeOutput;
  shown: Draft;
  onOpenLink(link: GraphRiverLinkVm): void;
  source: ReactNode;
}) {
  const others = otherProperties(model);
  const listed = others.find((p) => p.key === "okf:listed" && p.display.trim() !== "");
  const firstLink = model.incoming.find((link) => link.collection != null);

  if (shown.tags.length > 0) {
    return (
      <div className="journey-water-detail">
        <span className="journey-water-label">Tags</span>
        <div className="journey-water-tags">
          {shown.tags.slice(0, 6).map((tag) => (
            <span key={tag} className="journey-water-tag">
              #{tag}
            </span>
          ))}
          {shown.tags.length > 6 && (
            <span className="journey-water-quiet">+{shown.tags.length - 6}</span>
          )}
        </div>
        {model.description != null && model.description.trim() !== "" ? (
          <Description model={model} compact />
        ) : model.locator?.locator != null && !isOutside(model) ? (
          <p className="journey-water-source-line">
            <FileText className="size-3.5" aria-hidden />
            <span>{model.locator.locator}</span>
          </p>
        ) : null}
      </div>
    );
  }

  if (model.description != null && model.description.trim() !== "") {
    return (
      <div className="journey-water-detail">
        <span className="journey-water-label">Description</span>
        <Description model={model} />
        {firstLink !== undefined && (
          <button
            type="button"
            className="journey-water-related"
            onClick={() => onOpenLink(firstLink)}
          >
            <Link2 className="size-3.5" aria-hidden />
            <span>Linked from</span>
            <strong>{firstLink.source.title}</strong>
          </button>
        )}
      </div>
    );
  }

  if (listed !== undefined) {
    return (
      <div className="journey-water-detail">
        <span className="journey-water-label">{listed.key}</span>
        <p className="journey-water-prose">{listed.display}</p>
      </div>
    );
  }

  const longest = others.find((p) => {
    if (p.key === INTEGRITY_KEY) return false;
    const live = shown.properties.get(p.key);
    const val = live !== undefined ? String(live) : p.display;
    return val.trim().length > 0;
  });
  if (longest !== undefined) {
    const live = shown.properties.get(longest.key);
    const val = live !== undefined ? String(live) : longest.display;
    return (
      <div className="journey-water-detail">
        <span className="journey-water-label">{longest.key}</span>
        <p className="journey-water-prose">{val}</p>
        {firstLink !== undefined && (
          <button
            type="button"
            className="journey-water-related"
            onClick={() => onOpenLink(firstLink)}
          >
            <Link2 className="size-3.5" aria-hidden />
            <span>Linked from</span>
            <strong>{firstLink.source.title}</strong>
          </button>
        )}
      </div>
    );
  }

  if (firstLink !== undefined) {
    return (
      <div className="journey-water-detail">
        <span className="journey-water-label">Incoming links</span>
        <button
          type="button"
          className="journey-water-related"
          onClick={() => onOpenLink(firstLink)}
        >
          <Link2 className="size-3.5" aria-hidden />
          <span>Linked from</span>
          <strong>{firstLink.source.title}</strong>
        </button>
      </div>
    );
  }

  if (model.locator?.locator != null) {
    return (
      <div className="journey-water-detail">
        <span className="journey-water-label">Source</span>
        {source ?? (
          <p className="journey-water-source-line">
            <Lock className="size-3.5" aria-hidden />
            <span>{model.locator.locator}</span>
          </p>
        )}
      </div>
    );
  }

  return (
    <div className="journey-water-detail">
      <span className="journey-water-label">Notes & tags</span>
      <p className="journey-water-quiet">No description or tags yet.</p>
    </div>
  );
}

type FocusWanted = "save" | "edit" | "after-save" | "saving" | null;

export interface WaterInspectorProps extends PressedRowProps {
  /** The inspected file as the list or the search has it: it may be a page of Keeperbook. */
  file?: FinderHit | null;
  /** The inspected node, by its id in `drive`; `null` while there is none. */
  node: string | null;
  tick: RiverTick;
  /** The reading while it stands, for what the map does to it: read it again, leave an edit. */
  held: RefObject<InspectorModel | null>;
  /** Current focus stone, used to show collection member counts in the identity subtitle. */
  currentStone: GraphRiverStoneVm | null;
  /** Whether a file row (rather than the current collection) is selected. */
  isSelectedFile: boolean;
  /** Whether the root collection is currently in focus. */
  root: boolean;
  /** The drives the inspected stone is in, and the one whose part of it is shown. */
  drives: readonly DomainVm[];
  /** Every drive held on this device (including hidden ones), for duplicate-domain checks. */
  allDrives?: readonly DomainVm[];
  drive: DomainVm | null;
  onPickDrive(drive: DomainVm): void;
  linuxAskShortcuts?: boolean;
  onAskAbout?(resolution: AskNodeResolution, options?: { keyboard?: boolean }): void;
  /** Shared River handoff host for Ask and saved/live "Conversations about this" activation. */
  askHost?: AskDispatchHost;
  /** Optional direct saved-node opener when rendered outside RiverView (tests). */
  onOpenSavedNode?: AboutSectionProps["onOpenSavedNode"];
  expanded: boolean;
  onSetExpanded(open: boolean): void;
  onClose(): void;
  incomingShown: boolean;
  onToggleIncoming(): void;
  onOpenLink(link: GraphRiverLinkVm): void;
  /** keeper's own way to the person's browser; without one, a tab of the browser it stands in. */
  openAddress?: OpenAddress;
  /** keeper's own way out for what is no web page (D-89). */
  sources?: SourcesPort;
  onNewFile?(node: GraphRiverNodeVm): void;
  onNewFolder?(node: GraphRiverNodeVm): void;
  /** Read and write the rules of a place, for whoever works there (D-92). */
  onRules?(node: GraphRiverNodeVm): void;
  onRenameNode?(node: GraphRiverNodeVm, currentName: string): void;
  onDeleteNode?(node: GraphRiverNodeVm): void;
  /** Conversation opener for a saved conversation node (story 2.6). */
  conversation?: JourneyConversationShell;
  /** Promotion panel bridge for a session folder or saved conversation inside one (story 2.6). */
  promote?: JourneyPromoteShell;
  onOpenChat?(request: {
    node: GraphRiverNodeVm;
    threadId: string;
    environmentId: string;
    title: string;
  }): void;
  onOpenPromote?(request: {
    node: GraphRiverNodeVm;
    rootId: string;
    sessionId: string;
    sessionTitle: string;
  }): void;
  onRefuse?(sentence: string): void;
  agentResolver?: NodeRefResolver;
  /** Nothing is changed from here: it only says (`JourneyShell.changes`). */
  fixed?: boolean;
  /** The command of the inspected node, while it is saved (MW/AD-3). */
  command?: CommandRowProps;
}

/** What the graph knows stands there without it, and its failure is in the log. */
const NOBODY = { refuse() {} };

type AboutSectionLoader = NonNullable<JourneyConversationShell["aboutSection"]>;
const loadedAboutSections = new WeakMap<AboutSectionLoader, ComponentType<AboutSectionProps>>();

export function WaterInspector(props: WaterInspectorProps) {
  const { currentStone, isSelectedFile, root, expanded, incomingShown } = props;
  const { drive, openAddress = openInTab, sources } = props;
  const { pages } = useContext(DriveLookContext);
  const page = pageAt(
    pages,
    props.file,
    drive === null || props.node === null ? null : { drive, id: props.node },
  );
  const PageFacts = usePressed(factsPart(pages), page !== null, NOBODY);
  const inspector = useInspector(props.drive, props.node, props.tick);
  usePressedRow(props, props.onClose);
  useImperativeHandle(props.held, () => inspector);
  const { model, shown } = inspector;
  const askAvailable = useCanAskAbout(props.conversation);
  const askResolution: AskNodeResolution =
    drive === null || props.node === null
      ? { kind: "none" }
      : resolveInspectorTarget(
          inspector,
          { drive, id: props.node },
          props.allDrives ?? (props.drives.length > 0 ? props.drives : [drive]),
        );
  const heading = useId();
  const viewLegend = useId();
  const incomingHeading = useId();
  const panel = useRef<HTMLElement>(null);
  const restoreFocus = useRef<FocusWanted>(null);

  // biome-ignore lint/correctness/useExhaustiveDependencies: only a new node clears restore target.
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

  const isExpanded = expanded || inspector.editing;
  const aboutLoader = props.conversation?.aboutSection;
  const aboutTarget: AboutNodeTarget | null = useMemo(
    () =>
      aboutLoader !== undefined &&
      drive !== null &&
      props.node !== null &&
      inspector.status === "ready" &&
      inspector.error === null &&
      !inspector.editing &&
      model !== null &&
      model.node.id === props.node &&
      inspector.driveKey === driveKey(drive)
        ? { server: drive.server, domain: drive.domain, nodeId: model.node.id }
        : null,
    [
      aboutLoader,
      drive,
      props.node,
      inspector.status,
      inspector.error,
      inspector.editing,
      model,
      inspector.driveKey,
    ],
  );
  const [aboutFocusToken, setAboutFocusToken] = useState(0);
  const [aboutLoadRetry, setAboutLoadRetry] = useState(0);
  const [aboutLoadState, setAboutLoadState] = useState<{
    loader: AboutSectionLoader;
    component: ComponentType<AboutSectionProps> | null;
    failed: boolean;
  } | null>(null);
  const wantAboutSection =
    isExpanded && !inspector.editing && aboutTarget !== null && aboutLoader !== undefined;
  const cachedAboutComponent =
    aboutLoader === undefined ? null : (loadedAboutSections.get(aboutLoader) ?? null);

  // biome-ignore lint/correctness/useExhaustiveDependencies: `aboutLoadRetry` retries a failed lazy import.
  useEffect(() => {
    if (!wantAboutSection || aboutLoader === undefined || cachedAboutComponent !== null) return;
    let live = true;
    setAboutLoadState({ loader: aboutLoader, component: null, failed: false });
    void aboutLoader().then(
      (component) => {
        loadedAboutSections.set(aboutLoader, component);
        if (live) setAboutLoadState({ loader: aboutLoader, component, failed: false });
      },
      () => {
        const err = new Error("section_load_failed");
        err.stack = undefined;
        logFailure("journey.aboutSection")(err);
        if (live) setAboutLoadState({ loader: aboutLoader, component: null, failed: true });
      },
    );
    return () => {
      live = false;
    };
  }, [wantAboutSection, aboutLoader, cachedAboutComponent, aboutLoadRetry]);

  const matchedAboutLoad =
    aboutLoadState !== null && aboutLoadState.loader === aboutLoader ? aboutLoadState : null;
  const AboutSection = cachedAboutComponent ?? matchedAboutLoad?.component ?? null;
  const aboutLoadFailed = cachedAboutComponent === null && matchedAboutLoad?.failed === true;

  const inspectorLiveRef = useRef({
    mounted: true,
    target: aboutTarget,
    editing: inspector.editing,
  });
  inspectorLiveRef.current = {
    mounted: true,
    target: aboutTarget,
    editing: inspector.editing,
  };
  useEffect(() => {
    inspectorLiveRef.current.mounted = true;
    return () => {
      inspectorLiveRef.current.mounted = false;
    };
  }, []);

  const { askHost, onOpenSavedNode: directOpenSaved, onRefuse } = props;
  const activeAboutActionRef = useRef<number | null>(null);

  const beginAboutActivation = useCallback((): AboutActivationToken | null => {
    if (askHost === undefined) return null;
    const insp = inspectorLiveRef.current;
    if (!insp.mounted || insp.editing || insp.target === null) return null;
    const live = askHost.live.current;
    if (!askHost.mounted.current || !live.inspectorOpen || live.inspectedAt === null) return null;
    if (
      live.inspectedAt.drive.server !== insp.target.server ||
      live.inspectedAt.drive.domain !== insp.target.domain ||
      live.inspectedAt.id !== insp.target.nodeId
    ) {
      return null;
    }
    return {
      actionId: nextAskActionId(),
      visitTicket: live.ticket(),
      authorityGen: live.authorityGen(),
    };
  }, [askHost]);

  const openSavedAbout = useCallback(
    async (savedTarget: AboutNodeTarget, context?: AboutOpenContext): Promise<boolean> => {
      if (askHost === undefined) {
        const result = await directOpenSaved?.(savedTarget, context);
        return result !== false;
      }
      const originTarget = inspectorLiveRef.current.target;
      const actionId = context?.activation?.actionId ?? context?.actionId ?? nextAskActionId();
      const originTicket = context?.activation?.visitTicket ?? askHost.live.current.ticket();
      const originAuthorityGen =
        context?.activation?.authorityGen ?? askHost.live.current.authorityGen();
      const guard = attachAboutFocusGuard(context);
      const isCurrent = (): boolean => {
        if (
          guard.state.blurred ||
          guard.state.focusMoved ||
          document.visibilityState !== "visible" ||
          !document.hasFocus()
        ) {
          return false;
        }
        if (context !== undefined && !context.isCurrent()) return false;
        const insp = inspectorLiveRef.current;
        if (!insp.mounted || insp.editing) return false;
        if (
          originTarget !== null &&
          (insp.target === null ||
            insp.target.server !== originTarget.server ||
            insp.target.domain !== originTarget.domain ||
            insp.target.nodeId !== originTarget.nodeId)
        ) {
          return false;
        }
        const live = askHost.live.current;
        if (!askHost.mounted.current) return false;
        if (live.ticket() !== originTicket || live.authorityGen() !== originAuthorityGen) {
          return false;
        }
        if (!live.inspectorOpen || live.inspectedAt === null) return false;
        if (
          originTarget !== null &&
          (live.inspectedAt.drive.server !== originTarget.server ||
            live.inspectedAt.drive.domain !== originTarget.domain ||
            live.inspectedAt.id !== originTarget.nodeId)
        ) {
          return false;
        }
        return true;
      };
      try {
        if (!isCurrent()) return false;
        if (ASK_HANDOFF.get() === null) {
          try {
            await ASK_HANDOFF.load();
          } catch {
            const err = new Error("handoff_load_failed");
            err.stack = undefined;
            logFailure("journey.aboutNode.handoff")(err);
            if (isCurrent()) onRefuse?.("keeper could not open this saved conversation right now.");
            return false;
          }
        }
        if (!isCurrent()) return false;
        return (
          (await ASK_HANDOFF.get()?.openSavedAboutNode(
            savedTarget,
            askHost,
            (sentence) => onRefuse?.(sentence),
            {
              actionId,
              originTicket,
              originAuthorityGen,
              isCurrent,
              onModalFocus: guard.onModalFocus,
            },
          )) ?? false
        );
      } finally {
        guard.detach();
      }
    },
    [askHost, directOpenSaved, onRefuse],
  );
  const beforeAboutLiveOpen = useCallback(
    async (context?: AboutOpenContext): Promise<boolean> => {
      if (askHost === undefined || aboutTarget === null) return true;
      const originTarget = aboutTarget;
      const actionId = context?.activation?.actionId ?? context?.actionId ?? nextAskActionId();
      const originTicket = context?.activation?.visitTicket ?? askHost.live.current.ticket();
      const originAuthorityGen =
        context?.activation?.authorityGen ?? askHost.live.current.authorityGen();
      const guard = attachAboutFocusGuard(context);
      const isCurrent = (): boolean => {
        if (
          guard.state.blurred ||
          guard.state.focusMoved ||
          document.visibilityState !== "visible" ||
          !document.hasFocus()
        ) {
          return false;
        }
        if (context !== undefined && !context.isCurrent()) return false;
        const insp = inspectorLiveRef.current;
        if (!insp.mounted || insp.editing) return false;
        if (
          insp.target === null ||
          insp.target.server !== originTarget.server ||
          insp.target.domain !== originTarget.domain ||
          insp.target.nodeId !== originTarget.nodeId
        ) {
          return false;
        }
        const live = askHost.live.current;
        if (!askHost.mounted.current) return false;
        if (live.ticket() !== originTicket || live.authorityGen() !== originAuthorityGen) {
          return false;
        }
        if (
          !live.inspectorOpen ||
          live.inspectedAt === null ||
          live.inspectedAt.drive.server !== originTarget.server ||
          live.inspectedAt.drive.domain !== originTarget.domain ||
          live.inspectedAt.id !== originTarget.nodeId
        ) {
          return false;
        }
        return true;
      };
      try {
        if (!isCurrent()) return false;
        if (ASK_HANDOFF.get() === null) {
          try {
            await ASK_HANDOFF.load();
          } catch {
            const err = new Error("handoff_load_failed");
            err.stack = undefined;
            logFailure("journey.aboutNode.handoff")(err);
            return false;
          }
        }
        if (!isCurrent()) return false;
        const allowed =
          (await ASK_HANDOFF.get()?.prepareAboutLiveOpen(originTarget, askHost, {
            actionId,
            keyboard: context?.keyboard,
            originTicket,
            originAuthorityGen,
            isCurrent,
            onModalFocus: guard.onModalFocus,
          })) ?? false;
        if (allowed) activeAboutActionRef.current = actionId;
        return allowed;
      } finally {
        guard.detach();
      }
    },
    [askHost, aboutTarget],
  );
  const openAboutRow = useMemo(() => {
    const base = props.conversation?.openAboutRow;
    if (base === undefined) return undefined;
    if (askHost === undefined) return base;
    return async (
      rowTarget: { environmentId: string; threadId: string },
      options?: AskAttemptOptions,
    ): Promise<boolean> => {
      const actionId = options?.actionId ?? activeAboutActionRef.current ?? undefined;
      if (actionId !== undefined && activeAboutActionRef.current === actionId) {
        activeAboutActionRef.current = null;
      }
      try {
        const opened = await base(
          rowTarget,
          actionId === undefined ? options : { ...options, actionId },
        );
        if (actionId !== undefined) ASK_HANDOFF.get()?.settleAboutOpen(actionId, opened);
        return opened;
      } catch (err) {
        if (actionId !== undefined) ASK_HANDOFF.get()?.settleAboutOpen(actionId, false);
        throw err;
      }
    };
  }, [props.conversation?.openAboutRow, askHost]);
  const handleAboutRefuse = useCallback(
    (sentence: string) => {
      if (activeAboutActionRef.current !== null) {
        ASK_HANDOFF.get()?.clearAboutOpenFailure(activeAboutActionRef.current);
        activeAboutActionRef.current = null;
      }
      onRefuse?.(sentence);
    },
    [onRefuse],
  );

  const savedConversation =
    model === null || model.node.kind === "Collection" ? null : conversationRefOf(model);
  const localEnv = props.conversation?.localEnvironment() ?? null;
  const otherMachineConversation =
    savedConversation !== null && isOtherMachineConversation(savedConversation, localEnv);
  const conversationOrigin =
    savedConversation === null ? null : conversationOriginNote(savedConversation, localEnv);
  const isSavedConversation = savedConversation !== null;
  const [promoteTarget, setPromoteTarget] = useState<PromoteTarget | null>(null);
  const promoteShell = props.promote;
  useEffect(() => {
    if (model === null || drive === null || promoteShell === undefined) {
      setPromoteTarget(null);
      return;
    }
    const eligible = model.node.kind === "Collection" || isSavedConversation;
    if (!eligible) {
      setPromoteTarget(null);
      return;
    }
    let live = true;
    setPromoteTarget(null);
    void resolveNodePromote(coreClient(), drive, model, promoteShell, isSavedConversation).then(
      (target) => {
        if (live) setPromoteTarget(target);
      },
    );
    return () => {
      live = false;
    };
  }, [model, drive, promoteShell, isSavedConversation]);

  const locator = model === null ? undefined : propertyOf(model, LOCATOR_KEY);
  /** The address of what stands outside keeper, and what can be done with it. */
  const source =
    model === null ||
    model.locator?.locator == null ||
    !isOutside(model) ||
    drive === null ? null : (
      <SourceCard
        key={`${model.node.id} ${model.locator.kind} ${model.locator.locator}`}
        kind={model.locator.kind ?? null}
        address={model.locator.locator}
        addressShown={!isExpanded}
        needsSignIn={model.locator.needs_sign_in}
        open={openAddress}
        at={{ server: drive.server, domain: drive.domain, node: model.node.id }}
        sources={sources}
      />
    );
  const syncing = Object.keys(inspector.saved).length > 0 || anyPending(model);
  const integrity = model === null ? undefined : propertyOf(model, INTEGRITY_KEY);
  const isUntrusted = integrity?.display.toLowerCase().includes("untrusted") ?? false;

  const isCollection = model?.node.kind === "Collection";
  const category = isSelectedFile
    ? model !== null && isOutside(model)
      ? "Outside keeper"
      : "Selected file"
    : root && !isSelectedFile
      ? "Drive root"
      : "Current collection";

  const subtitle =
    model === null
      ? ""
      : isCollection && currentStone !== null && model.node.id === currentStone.node.id
        ? `Collection · ${countsLine(currentStone)}`
        : page !== null
          ? `${model.node.kind} · Keeperbook page`
          : [model.node.kind, model.locator?.format == null ? null : capital(model.locator.format)]
              .filter((part) => part !== null)
              .join(" · ");

  const drawableIncoming =
    model?.incoming.some((link) => link.relation === LINKS_TO && link.collection != null) ?? false;
  const elsewhereIncoming = model?.incoming.filter((link) => link.collection == null).length ?? 0;

  const startEdit = () => {
    restoreFocus.current = "save";
    if (!expanded) props.onSetExpanded(true);
    inspector.edit();
  };

  return (
    <aside
      ref={panel}
      className="journey-water-inspector"
      data-expanded={isExpanded ? "true" : "false"}
      aria-labelledby={heading}
      onKeyDown={(event) => {
        if (event.defaultPrevented) return;
        const target = event.target;
        const typing =
          target instanceof HTMLElement &&
          (target.tagName === "INPUT" ||
            target.tagName === "TEXTAREA" ||
            target.tagName === "SELECT" ||
            target.isContentEditable);
        if (event.key === "Escape") {
          if (inspector.editing) {
            event.preventDefault();
            restoreFocus.current = "edit";
            inspector.cancel();
            return;
          }
          event.preventDefault();
          props.onClose();
          return;
        }
        if (
          !typing &&
          (event.key === "i" || event.key === "I") &&
          !event.ctrlKey &&
          !event.metaKey &&
          !event.altKey
        ) {
          event.preventDefault();
          props.onClose();
        }
      }}
    >
      <div className="journey-water-inner">
        <header className="journey-water-head">
          <h2 className="journey-water-eyebrow">
            <Info className="size-3.5" aria-hidden />
            <span id={heading}>Inspector</span>
            <span className="journey-water-dot-sep" aria-hidden>
              ·
            </span>
            <span className="journey-water-cat">{category}</span>
          </h2>
          {props.drives.length > 1 && (
            // biome-ignore lint/a11y/useSemanticElements: a toolbar's group of toggles.
            <div role="group" aria-label="Inspect in" className="journey-water-drives">
              {props.drives.map((drive) => (
                <button
                  key={`${drive.server} ${drive.domain}`}
                  type="button"
                  aria-pressed={drive === props.drive}
                  className="journey-water-btn"
                  onClick={() => props.onPickDrive(drive)}
                >
                  <DriveMark drive={drive} />
                  {drive.domain}
                </button>
              ))}
            </div>
          )}
          <span className="journey-water-rule" aria-hidden />
          <div className="journey-water-head-actions">
            {!inspector.editing && model !== null && savedConversation !== null && (
              <button
                type="button"
                className="journey-water-btn"
                data-testid="inspector-open-conversation"
                disabled={props.conversation === undefined}
                title={
                  props.conversation === undefined
                    ? "Open this conversation in keeper on your computer."
                    : (conversationOrigin ?? undefined)
                }
                onClick={() => {
                  if (props.onOpenChat === undefined) return;
                  openSavedConversation(model.node, savedConversation, props.conversation, {
                    openChat: props.onOpenChat,
                    refuse: (sentence) => props.onRefuse?.(sentence),
                  });
                }}
              >
                {otherMachineConversation ? (
                  <ExternalLink className="size-3.5" aria-hidden />
                ) : (
                  <MessageSquare className="size-3.5" aria-hidden />
                )}
                {otherMachineConversation
                  ? "Open conversation (another machine)"
                  : "Open conversation"}
              </button>
            )}
            {!inspector.editing && askAvailable && askResolution.kind !== "none" && (
              <button
                type="button"
                className="journey-water-btn"
                data-testid="inspector-ask-about"
                aria-keyshortcuts={props.linuxAskShortcuts ? "Alt+A" : undefined}
                title={askAboutHint({
                  domain: drive?.domain,
                  merged: props.drives.length > 1,
                  linux: props.linuxAskShortcuts,
                })}
                onClick={(event) => {
                  const keyboard = event.detail === 0;
                  if (props.onAskAbout !== undefined) {
                    props.onAskAbout(askResolution, { keyboard });
                    return;
                  }
                  if (askResolution.kind === "refuse") {
                    props.onRefuse?.(askResolution.sentence);
                    return;
                  }
                  if (askResolution.kind === "target") {
                    askAbout(
                      { title: askResolution.target.title, link: askResolution.target.link },
                      props.conversation,
                      (sentence) => props.onRefuse?.(sentence),
                    );
                  }
                }}
              >
                <MessageCirclePlus className="size-3.5" aria-hidden />
                {ASK_ABOUT}
              </button>
            )}
            {!inspector.editing && model !== null && promoteTarget !== null && (
              <button
                type="button"
                className="journey-water-btn"
                data-testid="inspector-promote"
                disabled={
                  promoteTarget.rootId === null ||
                  promoteTarget.sessionId === null ||
                  promoteTarget.unavailable !== null
                }
                title={promoteTarget.unavailable ?? `Promote from “${promoteTarget.title}”`}
                onClick={() => {
                  if (
                    promoteTarget.rootId !== null &&
                    promoteTarget.sessionId !== null &&
                    promoteTarget.unavailable === null
                  ) {
                    props.onOpenPromote?.({
                      node: model.node,
                      rootId: promoteTarget.rootId,
                      sessionId: promoteTarget.sessionId,
                      sessionTitle: promoteTarget.title,
                    });
                  }
                }}
              >
                <ArrowUpRight className="size-3.5" aria-hidden />
                Promote…
              </button>
            )}
            {!inspector.editing && model !== null && isCollection && (
              <>
                {props.onNewFile !== undefined && (
                  <button
                    type="button"
                    className="journey-water-btn"
                    onClick={() => props.onNewFile?.(model.node)}
                  >
                    <FilePlus className="size-3.5" aria-hidden />
                    New file
                  </button>
                )}
                {props.onNewFolder !== undefined && (
                  <button
                    type="button"
                    className="journey-water-btn"
                    onClick={() => props.onNewFolder?.(model.node)}
                  >
                    <FolderPlus className="size-3.5" aria-hidden />
                    New folder
                  </button>
                )}
                {props.onRules !== undefined && (
                  <button
                    type="button"
                    className="journey-water-btn"
                    onClick={() => props.onRules?.(model.node)}
                  >
                    <ScrollText className="size-3.5" aria-hidden />
                    Rules
                  </button>
                )}
              </>
            )}
            {!inspector.editing && model !== null && !(root && !isSelectedFile) && (
              <>
                {props.onRenameNode !== undefined && (
                  <button
                    type="button"
                    className="journey-water-btn"
                    onClick={() => props.onRenameNode?.(model.node, model.node.title)}
                  >
                    <TextCursorInput className="size-3.5" aria-hidden />
                    Rename
                  </button>
                )}
                {props.onDeleteNode !== undefined && (
                  <button
                    type="button"
                    className="journey-water-btn journey-water-btn-danger"
                    onClick={() => props.onDeleteNode?.(model.node)}
                  >
                    <Trash2 className="size-3.5" aria-hidden />
                    Delete
                  </button>
                )}
              </>
            )}
            {!inspector.editing && model?.editable && props.fixed !== true && (
              <button type="button" className="journey-water-btn" data-edit onClick={startEdit}>
                <Pencil className="size-3.5" aria-hidden />
                Edit
              </button>
            )}
            <button
              type="button"
              className="journey-water-btn"
              data-testid="journey-inspector-toggle"
              aria-expanded={isExpanded}
              onClick={() => {
                if (isExpanded) {
                  if (inspector.editing) inspector.cancel();
                  props.onSetExpanded(false);
                } else {
                  props.onSetExpanded(true);
                }
              }}
            >
              {isExpanded ? (
                <>
                  Summary <ChevronDown className="size-3.5" aria-hidden />
                </>
              ) : (
                <>
                  All properties <ChevronUp className="size-3.5" aria-hidden />
                </>
              )}
            </button>
            <button
              type="button"
              className="journey-water-btn"
              data-fold=""
              aria-label="Close inspector"
              title="Close (I)"
              onClick={props.onClose}
            >
              <X className="size-3.5" aria-hidden />
            </button>
          </div>
        </header>

        {inspector.status === "loading" && model === null && (
          <p className="journey-water-quiet">Reading metadata…</p>
        )}
        {inspector.error !== null && (
          <div className="journey-water-error" role="alert">
            <span>{inspector.error}</span>
            {inspector.status !== "gone" && (
              <button type="button" className="journey-water-btn" onClick={inspector.retry}>
                Retry
              </button>
            )}
          </div>
        )}

        {props.command !== undefined && <CommandRow {...props.command} />}

        {model !== null &&
          shown !== null &&
          (!isExpanded ? (
            <>
              {(syncing || inspector.proposed.length > 0) && (
                <p className="journey-water-status" role="status">
                  {inspector.proposed.length > 0 ? PROPOSED_SENTENCE : SAVED_SENTENCE}
                </p>
              )}
              <div className="journey-water-summary journey-node-summary">
                <div className="journey-water-identity">
                  <div className="journey-water-subject">
                    <span className="journey-water-icon" aria-hidden>
                      {isCollection ? (
                        root && !isSelectedFile ? (
                          <Database className="size-5" />
                        ) : (
                          <FolderOpen className="size-5" />
                        )
                      ) : page !== null ? (
                        <PageIcon className="size-5" />
                      ) : (
                        <FileText className="size-5" />
                      )}
                    </span>
                    <div className="min-w-0">
                      <h3 className="journey-water-title" title={model.node.title}>
                        {model.node.title}
                      </h3>
                      <div className="journey-water-context">
                        <p className="journey-water-sub" title={subtitle}>
                          {subtitle}
                        </p>
                        {model.parent != null && (
                          <p className="journey-water-parent">
                            <CornerDownRight className="size-3.5" aria-hidden />
                            <span title={model.parent.title}>{model.parent.title}</span>
                          </p>
                        )}
                      </div>
                    </div>
                  </div>
                  <ReferenceLine model={model} />
                </div>

                <div className="journey-water-facts">
                  {isUntrusted ? (
                    <div className="journey-water-fact">
                      <span className="journey-water-label">Integrity</span>
                      <span className="journey-water-fact-val journey-water-warn">
                        <ShieldAlert className="size-3.5" aria-hidden />
                        {integrity?.display}
                      </span>
                    </div>
                  ) : shown.status !== "" ? (
                    <div className="journey-water-fact">
                      <span className="journey-water-label">Status</span>
                      <span className="journey-water-fact-val">
                        <span className="journey-chip-value">{shown.status}</span>
                      </span>
                    </div>
                  ) : (
                    <div className="journey-water-fact">
                      <span className="journey-water-label">Priority</span>
                      <span className="journey-water-fact-val">
                        <PriorityValue node={model.node} band={shown.priority} />
                      </span>
                    </div>
                  )}

                  <div className="journey-water-fact">
                    <span className="journey-water-label">Incoming links</span>
                    <span className="journey-water-fact-val">
                      {drawableIncoming || incomingShown ? (
                        <button
                          type="button"
                          className="journey-water-link-toggle"
                          onClick={props.onToggleIncoming}
                        >
                          {incomingShown ? (
                            <>
                              <CircleCheck className="size-3.5" aria-hidden /> Hide (
                              {model.incoming_total})
                            </>
                          ) : (
                            <>
                              <Link2 className="size-3.5" aria-hidden /> {model.incoming_total}
                            </>
                          )}
                        </button>
                      ) : (
                        <>
                          <Link2 className="size-3.5" aria-hidden />
                          {model.incoming_total}
                        </>
                      )}
                    </span>
                  </div>

                  {aboutTarget !== null && (
                    <div className="journey-water-fact">
                      <span className="journey-water-label">Conversations</span>
                      <span className="journey-water-fact-val">
                        <button
                          type="button"
                          className="journey-water-link-toggle"
                          data-testid="inspector-conversations-fact"
                          onClick={() => {
                            setAboutFocusToken((n) => n + 1);
                            props.onSetExpanded(true);
                          }}
                        >
                          <MessageSquare className="size-3.5" aria-hidden />
                          {ABOUT_SECTION_TITLE}
                        </button>
                      </span>
                    </div>
                  )}

                  {isCollection && shown.view !== null ? (
                    <>
                      <div className="journey-water-fact">
                        <span className="journey-water-label">View</span>
                        <span className="journey-water-fact-val">
                          {MODES.find((m) => m.id === shown.view?.mode)?.label ?? shown.view.mode}
                        </span>
                      </div>
                      <div className="journey-water-fact">
                        <span className="journey-water-label">Sort</span>
                        <span className="journey-water-fact-val">
                          {SORTS.find((s) => s.id === shown.view?.sort)?.label ?? shown.view.sort}
                        </span>
                      </div>
                    </>
                  ) : (
                    <>
                      <div className="journey-water-fact">
                        <span className="journey-water-label">
                          {model.node.date != null ? "Date" : "Type"}
                        </span>
                        <span className="journey-water-fact-val">
                          {model.node.date != null ? longDate(model.node.date) : model.node.kind}
                        </span>
                      </div>
                      <div className="journey-water-fact">
                        <span className="journey-water-label">
                          {isUntrusted || shown.status !== "" ? "Priority" : "Status"}
                        </span>
                        <span className="journey-water-fact-val">
                          {isUntrusted || shown.status !== "" ? (
                            <PriorityValue node={model.node} band={shown.priority} />
                          ) : (
                            <span className="journey-water-quiet">None</span>
                          )}
                        </span>
                      </div>
                    </>
                  )}
                  {page !== null && PageFacts !== null && <PageFacts at={page} />}
                  <NodeTimes times={model.times} />
                </div>

                <div className="journey-water-end">
                  {conversationOrigin !== null ? (
                    <div
                      className="journey-water-detail"
                      data-testid="inspector-conversation-origin"
                    >
                      <span className="journey-water-label">Conversation</span>
                      <p className="journey-water-quiet">{conversationOrigin}</p>
                    </div>
                  ) : (
                    <SummaryHighlight
                      model={model}
                      shown={shown}
                      onOpenLink={props.onOpenLink}
                      source={source}
                    />
                  )}
                </div>
              </div>
            </>
          ) : (
            <div className="journey-water-expanded" data-testid="journey-inspector-details">
              <div className="journey-water-subject">
                <span className="journey-water-icon" aria-hidden>
                  {isCollection ? (
                    root && !isSelectedFile ? (
                      <Database className="size-5" />
                    ) : (
                      <FolderOpen className="size-5" />
                    )
                  ) : (
                    <FileText className="size-5" />
                  )}
                </span>
                <div className="min-w-0">
                  <h3 className="journey-water-title" title={model.node.title}>
                    {model.node.title}
                  </h3>
                  <p className="journey-water-sub">{subtitle}</p>
                </div>
              </div>
              <ReferenceLine model={model} />
              {model.read_only_reason != null && (
                <p className="journey-water-quiet">{model.read_only_reason}</p>
              )}
              {model.queue_sentence != null && (
                <p className="journey-water-quiet">{model.queue_sentence}</p>
              )}

              <section aria-label="Properties">
                <dl className="journey-water-props-grid">
                  {model.parent != null && (
                    <WaterField label="Parent" inspector={inspector} lock={model.parent_lock}>
                      <span className="journey-value">{model.parent.title}</span>
                    </WaterField>
                  )}
                  <WaterField label="Type" inspector={inspector} lock={SERVER_LOCK}>
                    <span className="journey-value">{model.node.kind}</span>
                  </WaterField>
                  {model.node.date != null && (
                    <WaterField label="Date" inspector={inspector} lock={SERVER_LOCK}>
                      <span className="journey-value">{longDate(model.node.date)}</span>
                    </WaterField>
                  )}
                  <NodeTimes times={model.times} properties />
                  <WaterField label="Priority" field="priority" inspector={inspector}>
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
                        <PriorityValue node={model.node} band={shown.priority} />
                      </span>
                    )}
                  </WaterField>
                  <WaterField
                    label="Status"
                    field="status"
                    inspector={inspector}
                    lock={statusLock(model)}
                  >
                    {inspector.editing && statusLock(model) === null ? (
                      <input
                        className="journey-input"
                        aria-label="Status"
                        disabled={inspector.saving}
                        value={shown.status}
                        onChange={(event) => inspector.change("status", event.target.value)}
                      />
                    ) : shown.status === "" ? (
                      <span className="journey-water-quiet">None</span>
                    ) : (
                      <span className="journey-chip-value">{shown.status}</span>
                    )}
                  </WaterField>
                  <WaterField
                    label="Tags"
                    field="tags"
                    inspector={inspector}
                    wide={shown.tags.length > 2 || inspector.editing}
                  >
                    {inspector.editing ? (
                      <WaterTagsEditor
                        tags={shown.tags}
                        disabled={inspector.saving}
                        onChange={(tags) => inspector.change("tags", tags)}
                      />
                    ) : shown.tags.length === 0 ? (
                      <span className="journey-water-quiet">None</span>
                    ) : (
                      <span className="journey-water-tags">
                        {shown.tags.map((tag) => (
                          <span key={tag} className="journey-water-tag">
                            #{tag}
                          </span>
                        ))}
                      </span>
                    )}
                  </WaterField>
                  {otherProperties(model).map((property) => (
                    <WaterOtherProperty
                      key={property.key}
                      property={property}
                      inspector={inspector}
                      shown={shown}
                    />
                  ))}
                </dl>
              </section>

              {conversationOrigin !== null && (
                <section
                  className="journey-water-subsec"
                  aria-label="Conversation"
                  data-testid="inspector-conversation-section"
                >
                  <h4>Conversation</h4>
                  <p className="journey-water-quiet">{conversationOrigin}</p>
                </section>
              )}

              {model.description != null && model.description.trim() !== "" && (
                <section className="journey-water-subsec" aria-label="Description">
                  <h4>Description</h4>
                  <Description model={model} />
                </section>
              )}

              {model.locator?.locator != null && (
                <section className="journey-water-subsec" aria-label="Source">
                  <div className="journey-water-subsec-head">
                    <h4>Source</h4>
                    <LockMark reason={locator?.reason ?? "Names the file this node stands for."} />
                  </div>
                  {source ?? <p className="journey-water-source-path">{model.locator.locator}</p>}
                </section>
              )}

              {shown.view !== null && (
                <section className="journey-water-subsec" aria-labelledby={viewLegend}>
                  <h4 id={viewLegend}>
                    View
                    {inspector.proposed.includes("view") && <ProposedChip />}
                    {pendingMark(inspector.model, "view") !== null && (
                      <PendingChip pending={pendingMark(inspector.model, "view") ?? ""} />
                    )}
                  </h4>
                  {inspector.editing ? (
                    <div className="journey-water-view-edit">
                      <fieldset className="journey-water-modes">
                        <legend className="sr-only">Display</legend>
                        {MODES.map((mode) => (
                          <label key={mode.id} className="journey-mode">
                            <input
                              type="radio"
                              name={`${viewLegend}-mode`}
                              checked={shown.view?.mode === mode.id}
                              disabled={inspector.saving}
                              onChange={() =>
                                shown.view &&
                                inspector.change("view", { ...shown.view, mode: mode.id })
                              }
                            />
                            {mode.label}
                          </label>
                        ))}
                      </fieldset>
                      <label className="journey-select-row">
                        Rows
                        <select
                          className="journey-input"
                          value={shown.view.rows}
                          disabled={inspector.saving}
                          onChange={(event) =>
                            shown.view &&
                            inspector.change("view", {
                              ...shown.view,
                              rows: Number(event.target.value),
                            })
                          }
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
                          value={shown.view.sort}
                          disabled={inspector.saving}
                          onChange={(event) =>
                            shown.view &&
                            inspector.change("view", { ...shown.view, sort: event.target.value })
                          }
                        >
                          {SORTS.map((sort) => (
                            <option key={sort.id} value={sort.id}>
                              {`Priority, then ${sort.label.toLowerCase()}`}
                            </option>
                          ))}
                          {!SORTS.some((sort) => sort.id === shown.view?.sort) && (
                            <option value={shown.view.sort}>{shown.view.sort}</option>
                          )}
                        </select>
                      </label>
                    </div>
                  ) : (
                    <dl className="journey-water-props-grid">
                      <div className="journey-water-prop">
                        <dt>Display</dt>
                        <dd>
                          <span className="journey-water-prop-val">
                            {MODES.find((m) => m.id === shown.view?.mode)?.label ?? shown.view.mode}
                          </span>
                        </dd>
                      </div>
                      <div className="journey-water-prop">
                        <dt>Rows</dt>
                        <dd>
                          <span className="journey-water-prop-val">{shown.view.rows}</span>
                        </dd>
                      </div>
                      <div className="journey-water-prop">
                        <dt>Sort</dt>
                        <dd>
                          <span className="journey-water-prop-val">
                            {SORTS.find((s) => s.id === shown.view?.sort)?.label ?? shown.view.sort}
                          </span>
                        </dd>
                      </div>
                    </dl>
                  )}
                  {inspector.changedElsewhere("view") !== null && (
                    <p className="journey-field-note">
                      Changed elsewhere · now “{written(inspector.changedElsewhere("view"), "view")}
                      ”
                    </p>
                  )}
                  {inspector.fieldErrors.view !== undefined && (
                    <p className="journey-field-error" role="alert">
                      {inspector.fieldErrors.view}
                    </p>
                  )}
                </section>
              )}

              {wantAboutSection &&
                aboutTarget !== null &&
                (AboutSection !== null ? (
                  <AboutSection
                    target={aboutTarget}
                    graphTick={props.tick.seq}
                    onBeginActivation={askHost !== undefined ? beginAboutActivation : undefined}
                    onOpenSavedNode={openSavedAbout}
                    onRefuse={handleAboutRefuse}
                    onBeforeOpen={askHost !== undefined ? beforeAboutLiveOpen : undefined}
                    openAboutRow={openAboutRow}
                    afterKeysReleased={props.conversation?.afterKeysReleased}
                    focusHeadingToken={aboutFocusToken}
                  />
                ) : (
                  <section
                    className="journey-water-subsec"
                    aria-label={ABOUT_SECTION_TITLE}
                    data-testid="node-conversations-loading"
                  >
                    <h4>{ABOUT_SECTION_TITLE}</h4>
                    {aboutLoadFailed ? (
                      <div className="journey-water-subsec-head">
                        <p className="journey-water-quiet" role="status" aria-live="polite">
                          Some conversations could not be checked.
                        </p>
                        <button
                          type="button"
                          className="journey-water-btn"
                          onClick={() => setAboutLoadRetry((n) => n + 1)}
                        >
                          Retry
                        </button>
                      </div>
                    ) : (
                      <p className="journey-water-quiet" role="status" aria-live="polite">
                        Checking linked conversations…
                      </p>
                    )}
                  </section>
                ))}

              <section className="journey-water-subsec" aria-labelledby={incomingHeading}>
                <div className="journey-water-subsec-head">
                  <h4 id={incomingHeading}>
                    Incoming links <span className="journey-count">{model.incoming_total}</span>
                  </h4>
                  {(drawableIncoming || incomingShown) && (
                    <button
                      type="button"
                      className="journey-water-btn"
                      onClick={props.onToggleIncoming}
                    >
                      {incomingShown ? (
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
                {model.incoming.length === 0 ? (
                  <p className="journey-water-quiet">Nothing links here.</p>
                ) : (
                  <ul className="journey-water-links" aria-label="Incoming links">
                    {model.incoming
                      .filter((link) => link.collection != null)
                      .map((link) => (
                        <li key={link.edge_id}>
                          <button
                            type="button"
                            className="journey-water-link-item"
                            onClick={() => props.onOpenLink(link)}
                          >
                            <FileText className="size-3.5" aria-hidden />
                            <span>{link.source.title}</span>
                            <span className="journey-water-quiet">{link.collection?.title}</span>
                          </button>
                        </li>
                      ))}
                  </ul>
                )}
                {elsewhereIncoming > 0 && (
                  <p className="journey-water-quiet">
                    {elsewhereIncoming} more from a domain not on this device
                  </p>
                )}
              </section>

              <div className="journey-agent-slot" data-slot={JOURNEY_INSPECTOR_AGENT_SLOT}>
                {props.agentResolver !== undefined && (
                  <AgentSlot slot={JOURNEY_INSPECTOR_AGENT_SLOT} resolver={props.agentResolver} />
                )}
              </div>

              {(inspector.editing ||
                inspector.saveError !== null ||
                syncing ||
                inspector.proposed.length > 0) && (
                <footer className="journey-water-foot">
                  {syncing && (
                    <p className="journey-water-quiet" role="status">
                      {SAVED_SENTENCE}
                    </p>
                  )}
                  {inspector.proposed.length > 0 && !inspector.editing && (
                    <p className="journey-water-quiet" role="status">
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
            </div>
          ))}
      </div>
    </aside>
  );
}
