/**
 * The app's one A2UI mirror and what keeper itself does with it (A2UI/AD-12, AD-13; E03.1b).
 *
 * - {@link a2uiApp}: one mirror per document over the Core API's transport (`CoreClient`'s call
 *   and its watch of `a2ui.state_watch`, KD/AD-2), logging each painted revision ({@link logA2uiPaint}, at most
 *   `a2uiPresentMaxPerMinute` lines a minute: REQ-23's timing harness reads them in a real build,
 *   and `no-user-agent-gating` keeps a build flag out of `src/`).
 * - {@link startA2uiSurfaces}: subscribes it, and starts the opener, once per document; the
 *   `use-a2ui-surfaces` hook calls it when the registry lists the `a2ui` kind (macOS and Linux with
 *   an open store), so no build calls a command it lacks.
 * - {@link watchA2uiOpenings}: the opener. A surface an agent creates, or whose definition changes,
 *   is shown in an `a2ui` panel without moving focus; a `/state` change never opens anything, and
 *   closing a panel only hides its surface (REQ-05, REQ-08). A surface that asks for a slot a view
 *   of keeper's hosts (the journey's agent slots, RJ/AD-7) is drawn there and opens no panel.
 * - {@link dismissA2uiSurface}: the person's Dismiss, a dismissal through `a2ui.surface_delete`
 *   (REQ-07); only it deletes a surface.
 *
 * This module imports no `@a2ui/*`: only `src/components/a2ui/**` may (A2UI/AD-13).
 */
import { createStore } from "zustand/vanilla";
import { logFailure } from "@/lib/failure";
import { handsOver, typedOn } from "@/lib/hand-over";
import { A2UI_UNKNOWN_SURFACE_REASON, isA2uiCallError } from "@/lib/ipc/a2ui-call-error";
import {
  type HqStatusVm,
  hqStatusSubscribe,
  hqStatusUnsubscribe,
  type OrgAccountVm,
  type PanelTargetVm,
} from "@/lib/ipc/client";
import { createCoreA2uiTransport } from "@/lib/stores/a2ui-core-transport";
import {
  type A2uiMirror,
  type A2uiMirrorState,
  type A2uiPaintRecord,
  type A2uiSurfaceEntry,
  createA2uiMirror,
  logA2uiPaint,
} from "@/lib/stores/a2ui-mirror";
import { isHostedSlot } from "@/lib/stores/a2ui-slots";
import { A2UI_PANEL_KIND, type A2uiCalls, type A2uiTransport } from "@/lib/stores/a2ui-transport";
import { accountStore } from "@/lib/stores/account";
import { panelsStore } from "@/lib/stores/panels";
import { workBegan, workLost, writesWhenAsked } from "@/lib/work-at-close";
import A2UI_LIMITS from "../../../syncular/limits.json";

/** The window the paint log's bound counts over. */
const PAINT_WINDOW_MS = 60_000;

/**
 * `log` for at most `max` records per {@link PAINT_WINDOW_MS}; the rest are dropped, so a looping
 * agent cannot fill the log with paint lines.
 */
export function boundedPaintLog(
  log: (record: A2uiPaintRecord) => void,
  max: number = A2UI_LIMITS.a2uiPresentMaxPerMinute,
  now: () => number = () => performance.now(),
): (record: A2uiPaintRecord) => void {
  const at: number[] = [];
  return (record) => {
    const time = now();
    while (at.length > 0 && (at[0] ?? time) <= time - PAINT_WINDOW_MS) {
      at.shift();
    }
    if (at.length >= max) {
      return;
    }
    at.push(time);
    log(record);
  };
}

let transport: A2uiTransport | null = null;
let mirror: A2uiMirror | null = null;
let started = false;
let unregisterFlush: (() => void) | null = null;
let unsubscribeAccount: (() => void) | null = null;
let unsubscribeHqStatus: (() => void) | null = null;
let removeUnloadListeners: (() => void) | null = null;

function accountOwnerKey(vm: OrgAccountVm): string {
  if (!vm.configured || vm.state === "none" || vm.state === "signedOut" || vm.state === "blocked") {
    return "";
  }
  return `${vm.id ?? ""}\0${vm.issuerHost ?? ""}\0${vm.identity?.login ?? ""}`;
}

/**
 * Authoritative pairing/device owner key from {@link HqStatusVm}: detects pairing, device removal,
 * server changes, re-pairing (`device.clientId`), and sign-in transitions even when the optional
 * organization account does not change.
 */
function hqOwnerKey(vm: HqStatusVm): string {
  const phase = vm.phase ?? "";
  const server = vm.server ?? "";
  const clientId = vm.device?.clientId ?? "";
  const signInState = vm.signIn?.state ?? "";
  // Whose this device is, as its own disk says: absent or failed until that was read.
  const holder = JSON.stringify(vm.holder ?? null);
  return `${phase}\0${server}\0${clientId}\0${signInState}\0${holder}`;
}

/** The document's transport: the Core API's, unless a test installed another. */
function appTransport(): A2uiTransport {
  transport ??= createCoreA2uiTransport();
  return transport;
}

/** One `a2ui.*` operation as the person, over the transport the mirror has (keeper's bar at a panel). */
export function a2uiCall<K extends keyof A2uiCalls>(
  operation: K,
  input: A2uiCalls[K]["input"],
): Promise<A2uiCalls[K]["output"]> {
  return appTransport().call(operation, input);
}

/** The document's one A2UI mirror, created on first use; it subscribes only once started. */
export function a2uiApp(): A2uiMirror {
  mirror ??= createA2uiMirror(appTransport(), {
    onPaint: boundedPaintLog(logA2uiPaint),
    onTypedBegan: () => {
      workBegan();
      typedOn();
    },
    onTypedLost: workLost,
  });
  return mirror;
}

/**
 * Subscribe the app mirror and start the opener; once per document, never stopped: one subscription
 * lives as long as the document (D3), and the shell ends it when the document is replaced.
 */
export function startA2uiSurfaces(): void {
  if (started) {
    return;
  }
  started = true;
  const app = a2uiApp();
  watchA2uiOpenings(
    app,
    (target) => panelsStore.getState().presentPanel(target),
    (target) => panelsStore.getState().closeTarget(target),
  );
  // Flush pending debounced A2UI typing as keeper quits or locks (`close-report.ts`), and after a pause as every other
  // text: the mirror's own wait begins anew with each key, and there are ends that ask nobody (`hand-over.ts`).
  const stopAsking = writesWhenAsked(
    () => app.flushTyped(),
    () => app.typedNotKept().map((surfaceId) => ({ key: `panel ${surfaceId}` })),
  );
  const stopGiving = handsOver(() => void app.flushTyped().catch(logFailure("a2ui.handOver")));
  unregisterFlush = () => {
    stopAsking();
    stopGiving();
  };
  let lastAccountKey = accountOwnerKey(accountStore.getState().vm);
  unsubscribeAccount = accountStore.subscribe(({ vm }) => {
    const nextKey = accountOwnerKey(vm);
    if (nextKey !== lastAccountKey) {
      lastAccountKey = nextKey;
      app.invalidateAccount();
    }
  });
  let lastHqKey: string | null = null;
  let mirrorStarted = false;
  let hqCancelled = false;
  let hqSubscriptionId: string | null = null;
  unsubscribeHqStatus = () => {
    hqCancelled = true;
    const sid = hqSubscriptionId;
    hqSubscriptionId = null;
    if (sid !== null) {
      Promise.resolve(hqStatusUnsubscribe(sid)).catch(logFailure("a2ui.hq_status"));
    }
  };
  try {
    Promise.resolve(
      hqStatusSubscribe((status) => {
        if (hqCancelled || status === undefined || status === null) {
          return;
        }
        const nextKey = hqOwnerKey(status);
        if (lastHqKey === null) {
          lastHqKey = nextKey;
          // If the mirror has already started (or holds panels / pending reads) before the first
          // pairing snapshot arrives, revalidate instead of silently baselining a stale owner
          // (R905); subsequent identical snapshots stay no-ops.
          if (mirrorStarted || Object.keys(app.store.getState().surfaces).length > 0) {
            app.invalidateAccount();
          }
          return;
        }
        if (nextKey !== lastHqKey) {
          lastHqKey = nextKey;
          app.invalidateAccount();
        }
      }),
    ).then(
      (sid) => {
        if (typeof sid !== "string") {
          return;
        }
        if (hqCancelled) {
          Promise.resolve(hqStatusUnsubscribe(sid)).catch(logFailure("a2ui.hq_status"));
        } else {
          hqSubscriptionId = sid;
        }
      },
      // Another person is not heard of here then: Rust alone refuses what this window still sends for the former one.
      logFailure("a2ui.hq_status"),
    );
  } catch {
    // Ignore when running outside the shell IPC runtime (e.g., unit tests).
  }
  if (typeof window !== "undefined") {
    const onHide = () => {
      void app.flushTyped();
    };
    window.addEventListener("pagehide", onHide);
    window.addEventListener("beforeunload", onHide);
    removeUnloadListeners = () => {
      window.removeEventListener("pagehide", onHide);
      window.removeEventListener("beforeunload", onHide);
    };
  }
  mirrorStarted = true;
  app.start();
}

/**
 * The slots in which a panel stands that names none: one the person restored beside a slot's own, where
 * no panel strip is seen (D-125). By surface; for as long as this window is open.
 */
export const heldBeside = createStore<{ readonly slots: Readonly<Record<string, string>> }>(() => ({
  slots: {},
}));

/** `surfaceId` is shown in `slot` from now on, and in no panel of the strip. */
export function holdBeside(surfaceId: string, slot: string): void {
  heldBeside.setState(({ slots }) => ({ slots: { ...slots, [surfaceId]: slot } }));
  panelsStore.getState().closeTarget({ kind: A2UI_PANEL_KIND, surfaceId });
}

/** The slot a view of keeper's draws `surfaceId` in; `null` for one that stands in the strip. */
export function slotOfSurface(surfaceId: string): string | null {
  const own = a2uiApp().store.getState().surfaces[surfaceId]?.slot ?? null;
  return isHostedSlot(own) ? own : (heldBeside.getState().slots[surfaceId] ?? null);
}

/** What a definition is, for the opener: a change to any of these is a new definition. */
function fingerprint(entry: A2uiSurfaceEntry): string {
  return JSON.stringify([entry.catalogId, entry.title, entry.components, entry.slot]);
}

/**
 * Open a panel for each surface created, or whose definition (catalog, title, components) changed,
 * after the mirror's opening (D4). Surfaces present at the opening are the baseline and open
 * nothing (a restored panel shows them). A `/state` batch never changes a fingerprint, so it never
 * opens a panel; a surface that leaves the mirror leaves the baseline, so a re-created one opens.
 * A surface in a slot a view of keeper's hosts is drawn there, so its panel is closed (`close`):
 * a restored one at the baseline, and one open when the surface moves into the slot.
 */
export function watchA2uiOpenings(
  app: A2uiMirror,
  present: (target: PanelTargetVm) => void,
  close: (target: PanelTargetVm) => void = () => undefined,
): () => void {
  let baselined = false;
  const seen = new Map<string, string>();
  const check = (state: A2uiMirrorState) => {
    if (!state.opened) {
      baselined = false;
      seen.clear();
      return;
    }
    const entries = Object.values(state.surfaces);
    if (!baselined) {
      baselined = true;
      for (const entry of entries) {
        seen.set(entry.surfaceId, fingerprint(entry));
        if (isHostedSlot(entry.slot)) {
          close({ kind: A2UI_PANEL_KIND, surfaceId: entry.surfaceId });
        }
      }
      return;
    }
    for (const surfaceId of [...seen.keys()]) {
      if (state.surfaces[surfaceId] === undefined) {
        seen.delete(surfaceId);
      }
    }
    for (const entry of entries) {
      const next = fingerprint(entry);
      if (seen.get(entry.surfaceId) !== next) {
        seen.set(entry.surfaceId, next);
        // A hosted slot's surface is drawn by the view that hosts it, never in the Panel Strip.
        const target: PanelTargetVm = { kind: A2UI_PANEL_KIND, surfaceId: entry.surfaceId };
        const held = heldBeside.getState().slots[entry.surfaceId] !== undefined;
        if (isHostedSlot(entry.slot) || held) {
          close(target);
        } else {
          present(target);
        }
      }
    }
  };
  check(app.store.getState());
  return app.store.subscribe(check);
}

/**
 * The person's Dismiss (A2UI/AD-9): flushes any pending unsent `/draft` typing durably via
 * `a2ui.typed_keep` first (Story 1.4, AD-18) so the 30-day `Dismissed` kept state captures the
 * person's latest edits, then calls `a2ui.surface_delete` as the person. If flushing pending typing
 * cannot be confirmed (e.g. store locked or storage failure), deletion is deferred and the panel
 * and in-memory `/draft` stay intact. Answered, or `NOT_FOUND` `a2ui_unknown_surface` (already
 * gone): no panel holds the surface after, and a surface the store no longer holds leaves the
 * mirror too (an entry whose `deleteSurface` was lost, as when a lagging stream reopened), so the
 * opener's baseline forgets it and a re-created one opens again. Any other failure keeps the panel
 * and is logged. Resolves `true` when the panels were closed.
 */
export async function dismissA2uiSurface(surfaceId: string): Promise<boolean> {
  const target: PanelTargetVm = { kind: A2UI_PANEL_KIND, surfaceId };
  if (mirror?.hasPendingTyped(surfaceId)) {
    let flushed = await mirror.flushTyped(surfaceId);
    if (!flushed && mirror.typedOwnerUnknown()) {
      // They may be known by now, and this window not have heard of it. Rust keeps nothing with a turn from
      // before until that person's text was asked for, and puts by what the save would go over.
      await appTransport()
        .call("a2ui.typed_get", { surface_id: surfaceId })
        .catch(() => {
          logFailure("a2ui.dismiss")(new Error("a2ui.typed_get failed before dismiss"));
        });
      flushed = await mirror.flushTyped(surfaceId);
    }
    // Where it is not known who is signed in nothing can be kept, maybe for as long as keeper runs. The
    // person says that the panel may go, and it goes with what they typed, as it did before it was kept.
    if (!flushed && !mirror.typedOwnerUnknown()) {
      // AD-18: never log typed text; keep the panel mounted and `/draft` intact on unconfirmed flush.
      logFailure("a2ui.dismiss")(new Error("a2ui.typed_keep did not confirm before dismiss"));
      return false;
    }
  }
  try {
    await appTransport().call("a2ui.surface_delete", { surface_id: surfaceId });
  } catch (error) {
    // Gone only when the store says it holds no such surface: any other `NOT_FOUND` (no a2ui
    // module, `unknown_operation`) is a failed dismissal.
    if (
      !isA2uiCallError(error) ||
      error.code !== "NOT_FOUND" ||
      error.reason !== A2UI_UNKNOWN_SURFACE_REASON
    ) {
      logFailure("a2ui.dismiss")(error);
      return false;
    }
    a2uiApp().forget(surfaceId);
  }
  panelsStore.getState().closeTarget(target);
  return true;
}

/** Test-only: forget the document's mirror and opener; the next use builds them over `next`. */
export function resetA2uiAppForTest(next?: A2uiTransport): void {
  unregisterFlush?.();
  unregisterFlush = null;
  unsubscribeAccount?.();
  unsubscribeAccount = null;
  unsubscribeHqStatus?.();
  unsubscribeHqStatus = null;
  removeUnloadListeners?.();
  removeUnloadListeners = null;
  mirror?.dispose();
  mirror = null;
  transport = next ?? null;
  started = false;
  heldBeside.setState({ slots: {} });
}
