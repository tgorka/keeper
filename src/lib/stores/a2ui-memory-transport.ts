/**
 * An in-memory stand-in for `keeper-a2ui` behind the {@link A2uiTransport} seam, for tests and the
 * dev probe only. It is not the store: it keeps per-surface revisions, `/state` and components the
 * way the store's batches present them, so the mirror and the renderer can be driven end to end
 * without Rust.
 */
import { logFailure } from "@/lib/failure";
import {
  A2UI_LOCKED_REASON,
  A2UI_TYPED_OWNER_CHANGED_REASON,
  A2UI_TYPED_OWNER_UNKNOWN_REASON,
  A2UI_UNKNOWN_SURFACE_REASON,
} from "@/lib/ipc/a2ui-call-error";
import type { A2uiBatchVm } from "@/lib/ipc/gen/A2uiBatchVm";
import type { A2uiMessage } from "@/lib/ipc/gen/A2uiMessage";
import type { A2uiPanelOrigin } from "@/lib/ipc/gen/A2uiPanelOrigin";
import type { A2uiSaveAsk } from "@/lib/ipc/gen/A2uiSaveAsk";
import {
  createMemorySaved,
  type DismissedRow,
  type MemorySaved,
  type Origins,
  shownOrigin,
} from "@/lib/stores/a2ui/memory-saved";
import { A2UI_SURFACE_ID_PATTERN, newActionId } from "@/lib/stores/a2ui-mirror";
import { getAt, parsePointer, setAt } from "@/lib/stores/a2ui-pointer";
import {
  A2UI_CATALOG_ID,
  A2UI_CHROME_SOURCE,
  A2UI_DISMISSED_EVENT,
  type A2uiActionEmitInput,
  type A2uiActionEmitOutput,
  type A2uiCalls,
  type A2uiSubscribeBatchMeta,
  type A2uiTransport,
} from "@/lib/stores/a2ui-transport";

interface MemorySurface {
  /** The panel's own id, which a copy restored beside keeps. */
  panelId: string;
  restored: boolean;
  /** No agent here holds a token of it: restored, or from another device. */
  unheard: boolean;
  revision: number;
  epoch: number;
  catalogId: string;
  title?: string;
  /** The declared slot it asks for, as Rust's definition records it (RJ/AD-7). */
  slot?: string;
  /** Who drew it, as Rust remembers it (A2UI/AD-19). */
  origins: Origins;
  /** Standing ask by this panel's agent to save it (Story 3.1); in memory alone. */
  saveAsk?: A2uiSaveAsk;
  components: Record<string, unknown>[];
  state: unknown;
}

const SAVE_ASK_NAME_MAX_CHARS = 60;
const SAVE_ASK_NAME_MAX_BYTES = 224;
const SAVE_ASK_NOT_NOW_CAP = 256;
const SAVE_ASK_HIDDEN = /[\p{Default_Ignorable_Code_Point}\u2028-\u202e\ufff9-\ufffb]/gu;
const SAVE_ASK_NON_NAME =
  /^[\s\p{C}\p{Default_Ignorable_Code_Point}\p{Quotation_Mark}\u2800/\\()[\]{}<>:"'`|?*#%^&=,;.\-!\u00b4\u02b9-\u02bd\u02ca\u02cb\u02dd\u02ee\u02f4-\u02f6\u055a\u05f3\u05f4\u2024-\u2026\u2032-\u2037\u2057\u275b-\u2760\u3001-\u3003\u309b\ua78b\ua78c\uff01\uff0e\uff1a\uff1b\uff1f\uff40\uff9e\u{1f676}-\u{1f678}]+$/u;

function validateSaveAskName(raw: string): string {
  const utf8Bytes = new TextEncoder().encode(raw).byteLength;
  if ([...raw].length > SAVE_ASK_NAME_MAX_CHARS || utf8Bytes > SAVE_ASK_NAME_MAX_BYTES) {
    throw refusal("INVALID_ARGUMENT", "a2ui_save_ask_name");
  }
  const cleaned = raw
    .replace(SAVE_ASK_HIDDEN, "")
    .replace(/[\s\p{Cc}\u2800]+/gu, " ")
    .trim();
  if (cleaned === "" || SAVE_ASK_NON_NAME.test(cleaned)) {
    throw refusal("INVALID_ARGUMENT", "a2ui_save_ask_name");
  }
  return cleaned;
}

/** What a batch with the definition says of who drew it. */
function toldOf({ origins }: MemorySurface): Pick<A2uiBatchVm, "origin" | "fromSaved"> {
  const origin = shownOrigin(origins);
  return {
    ...(origin === undefined ? {} : { origin }),
    ...(origins.saved === undefined ? {} : { fromSaved: true }),
  };
}

/** One action the fake store appended, as `a2ui.action_poll` would answer it. */
export interface MemoryA2uiAction extends A2uiActionEmitInput {
  at_ms: number;
}

export interface MemoryA2uiCall {
  operation: keyof A2uiCalls;
  input: unknown;
}

export interface MemoryA2uiAgent {
  /** Creates the surface or replaces its definition (and `/state`, when given). */
  upsert(
    surfaceId: string,
    definition: {
      components: Record<string, unknown>[];
      state?: unknown;
      catalogId?: string;
      title?: string;
      /** The slot it asks for; absent: none. A definition says its slot whole, as Rust's does. */
      slot?: string;
      /** Who drew it, as it was told; what was told before stays, as in Rust. */
      origin?: A2uiPanelOrigin;
      /** What is drawn came from a saved state: `origin` is what that says, whatever was told. */
      fromSaved?: boolean;
    },
  ): void;
  /** Writes each `{path, value}` under `/state`, in one batch. */
  patch(surfaceId: string, patches: readonly { path: string; value: unknown }[]): void;
  remove(surfaceId: string): void;
  /** The surface came from another device: no agent of this one hears of a click on it. */
  adopt(surfaceId: string): void;
  /** As `a2ui.save_ask`: asks the person to save a live owned panel, with an optional name. */
  saveAsk(surfaceId: string, name?: string): { surface_id: string; status: "asked" };
  /** The fake store's current revision and `/state`, or `null`. */
  peek(surfaceId: string): { revision: number; state: unknown } | null;
}

export interface MemoryA2uiTransport {
  transport: A2uiTransport;
  agent: MemoryA2uiAgent;
  /** Every call made through the transport, in order. */
  calls: MemoryA2uiCall[];
  /** Every action appended, oldest first. */
  actions: MemoryA2uiAction[];
  /** Answers every held `a2ui.action_emit`. */
  releaseActions(): void;
  /** Rejects every held `a2ui.action_emit` with `reason`. */
  failActions(reason: string): void;
  /** How many `a2ui.action_emit` calls are held. */
  heldActions(): number;
  /** Whether `a2ui.action_emit` answers are held until released. */
  setHoldActions(hold: boolean): void;
  /** The next batch the fake store produces never reaches a subscriber: a lost revision. */
  dropNextBatch(): void;
  /** Hands a batch to every subscriber as it is, for hostile cases. */
  deliver(batch: A2uiBatchVm): void;
  /** In `startAsync` mode, the next subscription's start fails with `reason`. */
  failNextStart(reason: string): void;
  /** Switch the simulated authoritative account owner, advancing the monotonic turn token. */
  setOwner(ownerKey: string): void;
  /**
   * Nobody was known yet (`TypedOwner::unknown`): reads are empty and `typed_keep` is refused, and the
   * turns given out stay good for the owner {@link setOwner} says first.
   */
  setOwnerUnknownYet(): void;
  /** Simulate a locked daemon (`UNAVAILABLE`, reason `"locked"`) for `typed_*` calls. */
  setLocked(locked: boolean): void;
  /** Inspect stored typed text for `surfaceId` under `ownerKey` (defaults to current owner). */
  peekTyped(surfaceId: string, ownerKey?: string): Record<string, unknown> | null;
  /** The typed texts of `ownerKey` that went to the kept states of `surfaceId`, the oldest first. */
  peekKeptTyped(surfaceId: string, ownerKey: string): Record<string, unknown>[];
  /** Seed stored typed text for `surfaceId` under `ownerKey` (defaults to current owner). */
  seedTyped(surfaceId: string, typed: Record<string, unknown>, ownerKey?: string): void;
  /** The states kept on this device, and what a test does to them. */
  saved: Pick<MemorySaved, "keep" | "kept" | "damage" | "forgetNext" | "leave">;
  /** The clock of what is saved; the wall's until it is set. */
  setNow(ms: number): void;
}

/**
 * The store's refusal of a surface it does not hold, as the shell answers it: an `A2uiCallError`
 * (`code` `NOT_FOUND`, reason `a2ui_unknown_surface`) that is also an `Error` whose message is the
 * code.
 */
function notFound(): Error {
  return Object.assign(new Error("NOT_FOUND"), {
    code: "NOT_FOUND",
    reason: A2UI_UNKNOWN_SURFACE_REASON,
    retryable: false,
  });
}

function lockedError(): Error {
  return Object.assign(new Error("UNAVAILABLE"), {
    code: "UNAVAILABLE",
    reason: A2UI_LOCKED_REASON,
    retryable: true,
  });
}

function refusal(code: string, reason: string): Error {
  return Object.assign(new Error(code), { code, reason, retryable: false });
}

function ownerUnknownError(): Error {
  return Object.assign(new Error("UNAVAILABLE"), {
    code: "UNAVAILABLE",
    reason: A2UI_TYPED_OWNER_UNKNOWN_REASON,
    retryable: true,
  });
}

function ownerChangedError(): Error {
  return Object.assign(new Error("CONFLICT"), {
    code: "CONFLICT",
    reason: A2UI_TYPED_OWNER_CHANGED_REASON,
    retryable: false,
  });
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function valueContainsDraftPath(value: unknown): boolean {
  const stack: unknown[] = [value];
  while (stack.length > 0) {
    const item = stack.pop();
    if (Array.isArray(item)) {
      for (let i = 0; i < item.length; i += 1) {
        stack.push(item[i]);
      }
    } else if (isPlainObject(item)) {
      const ptr = item["@path"];
      if (typeof ptr === "string" && (ptr === "/draft" || ptr.startsWith("/draft/"))) {
        return true;
      }
      for (const child of Object.values(item)) {
        stack.push(child);
      }
    }
  }
  return false;
}

function componentActionReferencesDraft(
  components: readonly Record<string, unknown>[],
  sourceComponentId: string,
  eventName: string,
): boolean {
  const component = components.find((item) => item.id === sourceComponentId);
  if (component === undefined || !isPlainObject(component.action)) {
    return false;
  }
  const event = component.action.event;
  if (!isPlainObject(event) || event.name !== eventName) {
    return false;
  }
  return valueContainsDraftPath(event.context);
}

interface Held {
  answer: A2uiActionEmitOutput;
  resolve: (output: A2uiActionEmitOutput) => void;
  reject: (error: Error) => void;
}

export function createMemoryA2uiTransport(
  options: {
    holdActions?: boolean;
    /**
     * Opens each subscription a microtask later, as the shell's `invoke` does: the seam's
     * asynchronous start, its failure logged through `logFailure`, nothing after the unsubscribe.
     */
    startAsync?: boolean;
  } = {},
): MemoryA2uiTransport {
  const surfaces = new Map<string, MemorySurface>();
  const subscribers = new Set<(batch: A2uiBatchVm, meta?: A2uiSubscribeBatchMeta) => void>();
  const calls: MemoryA2uiCall[] = [];
  /** Dismissed panels whose agent holds a token: their row stays, with what was told of them. */
  const dismissed = new Map<string, DismissedRow>();
  let nextPanel = 1;
  let clock: number | null = null;
  const now = () => clock ?? Date.now();
  const actions: MemoryA2uiAction[] = [];
  const answered = new Map<string, A2uiActionEmitOutput>();
  let held: Held[] = [];
  let holdActions = options.holdActions ?? false;
  let dropNext = false;
  let failStart: string | null = null;
  let currentOwner = "local";
  let nextTurn = 1;
  let nextEpoch = 1;
  let locked = false;
  let ownerUnknown = false;
  /** Turns given out before anybody was known, by panel, until something is kept with them. */
  const early = new Map<string, "unread" | "read">();
  const keptTyped: { surfaceId: string; owner: string; typed: Record<string, unknown> }[] = [];
  const typedByOwner = new Map<string, Map<string, Record<string, unknown>>>();
  const issuedTurns = new Map<string, number>();
  const saveAskNotNow: string[] = [];
  let saveAskSeq = 0;

  const muteSaveAsk = (surfaceId: string) => {
    const existingIndex = saveAskNotNow.indexOf(surfaceId);
    if (existingIndex >= 0) {
      saveAskNotNow.splice(existingIndex, 1);
    } else if (saveAskNotNow.length >= SAVE_ASK_NOT_NOW_CAP) {
      saveAskNotNow.shift();
    }
    saveAskNotNow.push(surfaceId);
  };

  const turnKey = (surfaceId: string, epoch: number): string =>
    `${currentOwner}\0${surfaceId}\0${epoch}`;

  const currentTurn = (surfaceId: string, epoch: number): number | undefined => {
    if (locked) {
      return undefined;
    }
    const key = turnKey(surfaceId, epoch);
    let turn = issuedTurns.get(key);
    if (turn === undefined) {
      turn = nextTurn;
      nextTurn += 1;
      issuedTurns.set(key, turn);
    }
    return turn;
  };

  const ownerTyped = (ownerKey: string): Map<string, Record<string, unknown>> => {
    let map = typedByOwner.get(ownerKey);
    if (map === undefined) {
      map = new Map();
      typedByOwner.set(ownerKey, map);
    }
    return map;
  };

  const deliver = (batch: A2uiBatchVm) => {
    for (const subscriber of [...subscribers]) {
      subscriber(batch, { opening: false });
    }
  };

  const produce = (batch: A2uiBatchVm) => {
    if (dropNext) {
      dropNext = false;
      return;
    }
    deliver(batch);
  };

  const fullBatch = (surfaceId: string, surface: MemorySurface): A2uiBatchVm => {
    const turn = currentTurn(surfaceId, surface.epoch);
    return {
      surfaceId,
      revision: surface.revision,
      ...(surface.title === undefined ? {} : { title: surface.title }),
      ...(surface.slot === undefined ? {} : { slot: surface.slot }),
      ...(surface.restored ? { restored: true } : {}),
      ...(surface.unheard ? { unheard: true } : {}),
      ...toldOf(surface),
      ...(surface.saveAsk === undefined ? {} : { saveAsk: { ...surface.saveAsk } }),
      ...(turn === undefined ? {} : { turn }),
      messages: [
        { version: "1.0", createSurface: { surfaceId, catalogId: surface.catalogId } },
        { version: "1.0", updateComponents: { surfaceId, components: surface.components } },
        { version: "1.0", updateDataModel: { surfaceId, path: "/state", value: surface.state } },
      ],
    };
  };

  const statePointer = (path: string): string[] => {
    const segments = parsePointer(path);
    if (segments === null || segments[0] !== "state") {
      throw new Error(`${path} is not under /state`);
    }
    return segments.slice(1);
  };

  const agent: MemoryA2uiAgent = {
    upsert(surfaceId, definition) {
      const existing = surfaces.get(surfaceId);
      // An agent draws over its own dismissed panel, or a new one.
      const gone = dismissed.get(surfaceId);
      const panelId = existing?.panelId ?? gone?.panelId ?? `panel-${nextPanel++}`;
      const own = existing?.origins.own ?? gone?.own;
      dismissed.delete(surfaceId);
      const surface: MemorySurface = {
        panelId,
        restored: existing?.restored ?? false,
        unheard: existing?.unheard ?? false,
        revision: (existing?.revision ?? 0) + 1,
        epoch: existing?.epoch ?? nextEpoch++,
        catalogId: definition.catalogId ?? existing?.catalogId ?? A2UI_CATALOG_ID,
        title: definition.title ?? existing?.title,
        slot: definition.slot,
        // What was told first stays, and an agent that draws anew with a state ends what a saved one said.
        origins:
          definition.fromSaved === true
            ? { own, saved: { word: definition.origin } }
            : {
                own: own ?? definition.origin,
                saved: definition.state === undefined ? existing?.origins.saved : undefined,
              },
        saveAsk:
          existing !== undefined && definition.fromSaved !== true ? existing.saveAsk : undefined,
        components: definition.components,
        state: definition.state ?? existing?.state ?? {},
      };
      surfaces.set(surfaceId, surface);
      const messages: A2uiMessage[] = [];
      if (existing === undefined || existing.catalogId !== surface.catalogId) {
        messages.push({
          version: "1.0",
          createSurface: { surfaceId, catalogId: surface.catalogId },
        });
      }
      messages.push(
        { version: "1.0", updateComponents: { surfaceId, components: surface.components } },
        { version: "1.0", updateDataModel: { surfaceId, path: "/state", value: surface.state } },
      );
      const turn = currentTurn(surfaceId, surface.epoch);
      produce({
        surfaceId,
        revision: surface.revision,
        ...(definition.title === undefined ? {} : { title: definition.title }),
        ...(definition.slot === undefined ? {} : { slot: definition.slot }),
        ...(surface.restored ? { restored: true } : {}),
        ...(surface.unheard ? { unheard: true } : {}),
        ...toldOf(surface),
        ...(surface.saveAsk === undefined ? {} : { saveAsk: { ...surface.saveAsk } }),
        ...(turn === undefined ? {} : { turn }),
        messages,
      });
    },
    patch(surfaceId, patches) {
      const surface = surfaces.get(surfaceId);
      if (surface === undefined) {
        throw new Error(`no surface ${surfaceId}`);
      }
      for (const { path, value } of patches) {
        surface.state = setAt(surface.state, statePointer(path), value);
      }
      surface.revision += 1;
      const turn = currentTurn(surfaceId, surface.epoch);
      produce({
        surfaceId,
        revision: surface.revision,
        ...(turn === undefined ? {} : { turn }),
        messages: patches.map(({ path, value }) => ({
          version: "1.0",
          updateDataModel: { surfaceId, path, value },
        })),
      });
    },
    adopt(surfaceId) {
      const surface = surfaces.get(surfaceId);
      if (surface === undefined) {
        throw new Error(`no surface ${surfaceId}`);
      }
      surface.unheard = true;
      surface.saveAsk = undefined;
      surface.revision += 1;
      produce(fullBatch(surfaceId, surface));
    },
    saveAsk(surfaceId, name) {
      if (!A2UI_SURFACE_ID_PATTERN.test(surfaceId)) {
        throw refusal("INVALID_ARGUMENT", "a2ui_surface_id");
      }
      const cleaned = name === undefined ? undefined : validateSaveAskName(name);
      const surface = surfaces.get(surfaceId);
      if (surface === undefined || surface.unheard) {
        throw notFound();
      }
      if (!saveAskNotNow.includes(surfaceId)) {
        const same = surface.saveAsk !== undefined && surface.saveAsk.name === cleaned;
        if (!same) {
          saveAskSeq += 1;
          const ask: A2uiSaveAsk = {
            seq: saveAskSeq,
            ...(cleaned === undefined ? {} : { name: cleaned }),
          };
          surface.saveAsk = ask;
          produce({
            surfaceId,
            revision: surface.revision,
            messages: [],
            saveAsk: { ...ask },
          });
        }
      }
      return { surface_id: surfaceId, status: "asked" };
    },
    remove(surfaceId) {
      remove(surfaceId, "deleted");
    },
    peek(surfaceId) {
      const surface = surfaces.get(surfaceId);
      return surface === undefined ? null : { revision: surface.revision, state: surface.state };
    },
  };

  /** Takes a surface away, its last state kept first. */
  function remove(surfaceId: string, why: "deleted" | "dismissed") {
    const surface = surfaces.get(surfaceId);
    if (surface === undefined) {
      return;
    }
    saved.keep(surfaceId, surface, why);
    if (why === "dismissed" && !surface.unheard) {
      dismissed.set(surfaceId, { panelId: surface.panelId, own: surface.origins.own });
    }
    surfaces.delete(surfaceId);
    // As the store does it, what was typed goes into the kept state of the panel that goes.
    for (const [owner, map] of typedByOwner) {
      const typed = map.get(surfaceId);
      if (typed !== undefined) keptTyped.push({ surfaceId, owner, typed });
      map.delete(surfaceId);
    }
    produce({
      surfaceId,
      revision: surface.revision + 1,
      messages: [{ version: "1.0", deleteSurface: { surfaceId } }],
    });
  }

  const saved = createMemorySaved({
    surfaces,
    dismissed,
    now,
    refuse: refusal,
    typed: (surfaceId) => ownerTyped(currentOwner).get(surfaceId) ?? {},
    setTyped(surfaceId, typed) {
      const map = ownerTyped(currentOwner);
      if (Object.keys(typed).length === 0) map.delete(surfaceId);
      else map.set(surfaceId, JSON.parse(JSON.stringify(typed)) as Record<string, unknown>);
    },
    owner: () => currentOwner,
    typists: (surfaceId) =>
      [...typedByOwner].filter(([, map]) => map.has(surfaceId)).map(([owner]) => owner),
    draw(surfaceId, panel, beside, origins) {
      const existing = surfaces.get(surfaceId);
      dismissed.delete(surfaceId);
      const surface: MemorySurface = {
        panelId: panel.panel_id,
        restored: beside || (existing?.restored ?? false),
        unheard: beside || (existing?.unheard ?? false),
        revision: (existing?.revision ?? 0) + 1,
        // A new document: no turn of the one before is good for it.
        epoch: nextEpoch++,
        catalogId: panel.catalog_id,
        title: panel.title ?? undefined,
        // Beside stands in no slot; in its own place it keeps the one it has, or none, and one that was
        // dismissed gets the saved state's.
        slot: beside
          ? undefined
          : existing === undefined
            ? (panel.slot ?? undefined)
            : existing.slot,
        origins,
        saveAsk: undefined,
        components: JSON.parse(JSON.stringify(panel.components)) as Record<string, unknown>[],
        state: JSON.parse(JSON.stringify(panel.state)) as unknown,
      };
      surfaces.set(surfaceId, surface);
      queueMicrotask(() => {
        if (surfaces.get(surfaceId) === surface) produce(fullBatch(surfaceId, surface));
      });
      return surface.revision;
    },
    onKept(surfaceId) {
      const surface = surfaces.get(surfaceId);
      if (surface !== undefined && surface.saveAsk !== undefined) {
        surface.saveAsk = undefined;
        produce({ surfaceId, revision: surface.revision, messages: [] });
      }
    },
  });

  const handlers: {
    [K in keyof A2uiCalls]: (input: A2uiCalls[K]["input"]) => Promise<A2uiCalls[K]["output"]>;
  } = {
    ...saved.handlers,
    "a2ui.state_get": async (input) => {
      const surface = surfaces.get(input.surface_id);
      if (surface === undefined) {
        throw notFound();
      }
      const value =
        input.path === undefined ? surface.state : getAt(surface.state, statePointer(input.path));
      return { surface_id: input.surface_id, revision: surface.revision, value: value ?? null };
    },
    "a2ui.action_emit": (input) => {
      const surface = surfaces.get(input.surface_id);
      if (surface === undefined) {
        return Promise.reject(notFound());
      }
      if (surface.unheard) {
        const reason = surface.restored ? "a2ui_restored" : "a2ui_unheard";
        return Promise.reject(refusal("INVALID_ARGUMENT", reason));
      }
      if (input.turn !== undefined && input.turn !== null) {
        if (locked) {
          return Promise.reject(lockedError());
        }
        const expectedTurn = issuedTurns.get(turnKey(input.surface_id, surface.epoch));
        if (
          typeof input.turn !== "number" ||
          expectedTurn === undefined ||
          input.turn !== expectedTurn
        ) {
          return Promise.reject(ownerChangedError());
        }
      } else if (
        componentActionReferencesDraft(surface.components, input.source_component_id, input.event)
      ) {
        return Promise.reject(ownerChangedError());
      }
      const replay = answered.get(input.action_id);
      if (replay !== undefined) {
        return Promise.resolve(replay);
      }
      const at_ms = Date.now();
      const answer = { action_id: input.action_id, at_ms };
      answered.set(input.action_id, answer);
      actions.push({ ...input, at_ms });
      if (!holdActions) {
        return Promise.resolve(answer);
      }
      return new Promise((resolve, reject) => {
        held.push({ answer, resolve, reject });
      });
    },
    "a2ui.surface_delete": async (input) => {
      const surface = surfaces.get(input.surface_id);
      if (surface === undefined) {
        throw notFound();
      }
      remove(input.surface_id, "dismissed");
      actions.push({
        surface_id: input.surface_id,
        action_id: newActionId(),
        source_component_id: A2UI_CHROME_SOURCE,
        event: A2UI_DISMISSED_EVENT,
        context: {},
        at_ms: Date.now(),
      });
      return { surface_id: input.surface_id };
    },
    "a2ui.typed_keep": async (input) => {
      if (locked) {
        throw lockedError();
      }
      const surface = surfaces.get(input.surface_id);
      if (surface === undefined) {
        throw notFound();
      }
      const expectedTurn = issuedTurns.get(turnKey(input.surface_id, surface.epoch));
      if (
        typeof input.turn !== "number" ||
        expectedTurn === undefined ||
        input.turn !== expectedTurn
      ) {
        throw ownerChangedError();
      }
      // Keeping goes over the whole of what is there, so the first known owner has to read it first.
      if (ownerUnknown || early.get(input.surface_id) === "unread") {
        throw ownerUnknownError();
      }
      const map = ownerTyped(currentOwner);
      // What the first save with such a turn does not hold of theirs goes to the panel's kept states.
      const former = map.get(input.surface_id);
      if (
        early.delete(input.surface_id) &&
        former !== undefined &&
        Object.entries(former).some(
          ([path, value]) => JSON.stringify(input.typed[path]) !== JSON.stringify(value),
        )
      ) {
        keptTyped.push({ surfaceId: input.surface_id, owner: currentOwner, typed: former });
      }
      if (Object.keys(input.typed).length === 0) {
        map.delete(input.surface_id);
      } else {
        map.set(
          input.surface_id,
          JSON.parse(JSON.stringify(input.typed)) as Record<string, unknown>,
        );
      }
      return { surface_id: input.surface_id, turn: expectedTurn };
    },
    "a2ui.typed_get": async (input) => {
      if (locked) {
        throw lockedError();
      }
      const surface = surfaces.get(input.surface_id);
      if (surface === undefined) {
        throw notFound();
      }
      const turn = currentTurn(input.surface_id, surface.epoch);
      if (turn === undefined) {
        throw lockedError();
      }
      const heldTyped = ownerTyped(currentOwner).get(input.surface_id);
      if (!ownerUnknown && early.has(input.surface_id)) early.set(input.surface_id, "read");
      return {
        surface_id: input.surface_id,
        typed:
          heldTyped === undefined
            ? {}
            : (JSON.parse(JSON.stringify(heldTyped)) as Record<string, unknown>),
        turn,
      };
    },
    "a2ui.save_ask_clear": async (input) => {
      if (!A2UI_SURFACE_ID_PATTERN.test(input.surface_id)) {
        throw refusal("INVALID_ARGUMENT", "a2ui_surface_id");
      }
      if (input.not_now === true) {
        muteSaveAsk(input.surface_id);
      }
      const surface = surfaces.get(input.surface_id);
      if (surface !== undefined && surface.saveAsk !== undefined) {
        surface.saveAsk = undefined;
        produce({ surfaceId: input.surface_id, revision: surface.revision, messages: [] });
      }
      return { surface_id: input.surface_id };
    },
  };

  const transport: A2uiTransport = {
    call(operation, input) {
      calls.push({ operation, input });
      return handlers[operation](input);
    },
    subscribe(onBatch, onOpened, onFailed, onOpeningComplete) {
      if (options.startAsync !== true) {
        for (const [surfaceId, surface] of surfaces) {
          onBatch(fullBatch(surfaceId, surface), { opening: true, openingId: 1 });
        }
        onOpeningComplete?.(1);
        onOpened?.();
        subscribers.add(onBatch);
        return () => {
          subscribers.delete(onBatch);
        };
      }
      let live = true;
      const gated = (batch: A2uiBatchVm, meta?: A2uiSubscribeBatchMeta) => {
        if (live) {
          onBatch(batch, meta);
        }
      };
      const failure = failStart;
      failStart = null;
      void Promise.resolve()
        .then(() => {
          if (failure !== null) {
            throw new Error(failure);
          }
          if (!live) {
            return;
          }
          for (const [surfaceId, surface] of surfaces) {
            gated(fullBatch(surfaceId, surface), { opening: true, openingId: 1 });
          }
          if (live) {
            onOpeningComplete?.(1);
            onOpened?.();
          }
          subscribers.add(gated);
        })
        .catch((error: unknown) => {
          logFailure("a2ui.subscribe")(error);
          if (live) {
            live = false;
            onFailed?.(error);
          }
        });
      return () => {
        live = false;
        subscribers.delete(gated);
      };
    },
  };

  return {
    transport,
    agent,
    calls,
    actions,
    releaseActions() {
      const pending = held;
      held = [];
      for (const item of pending) {
        item.resolve(item.answer);
      }
    },
    failActions(reason) {
      const pending = held;
      held = [];
      for (const item of pending) {
        item.reject(new Error(reason));
      }
    },
    heldActions: () => held.length,
    setHoldActions(hold) {
      holdActions = hold;
    },
    dropNextBatch() {
      dropNext = true;
    },
    deliver,
    failNextStart(reason) {
      failStart = reason;
    },
    setOwnerUnknownYet() {
      ownerUnknown = true;
      currentOwner = "\u0000unknown";
      issuedTurns.clear();
    },
    setOwner(ownerKey) {
      if (ownerUnknown) {
        // As the store does it: the turns given out are the first known owner's from now on.
        const given = [...surfaces].map(
          ([id, { epoch }]) => [id, epoch, issuedTurns.get(turnKey(id, epoch))] as const,
        );
        ownerUnknown = false;
        currentOwner = ownerKey;
        issuedTurns.clear();
        for (const [id, epoch, turn] of given) {
          if (turn !== undefined) {
            issuedTurns.set(turnKey(id, epoch), turn);
            early.set(id, "unread");
          }
        }
        return;
      }
      if (ownerKey !== currentOwner) {
        currentOwner = ownerKey;
        issuedTurns.clear();
      }
    },
    setLocked(next) {
      locked = next;
    },
    saved,
    setNow(ms) {
      clock = ms;
    },
    peekTyped(surfaceId, ownerKey = currentOwner) {
      const heldTyped = typedByOwner.get(ownerKey)?.get(surfaceId);
      return heldTyped === undefined
        ? null
        : (JSON.parse(JSON.stringify(heldTyped)) as Record<string, unknown>);
    },
    peekKeptTyped: (surfaceId, ownerKey) =>
      keptTyped
        .filter((kept) => kept.surfaceId === surfaceId && kept.owner === ownerKey)
        .map((kept) => kept.typed),
    seedTyped(surfaceId, typed, ownerKey = currentOwner) {
      ownerTyped(ownerKey).set(
        surfaceId,
        JSON.parse(JSON.stringify(typed)) as Record<string, unknown>,
      );
    },
  };
}
