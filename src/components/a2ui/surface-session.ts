/**
 * One rendered surface's processor, fed from the webview's mirror (A2UI/AD-12, INV-4, INV-5).
 *
 * The processor holds the one catalog the surface names: `keeper:graph/v1`'s implementations for a
 * graph surface, `keeper:a2ui/v1`'s for any other, so a v1 surface never draws a reference component
 * (RJ/AD-6).
 *
 * The mirror holds what Rust sent; this hook turns it into the `SurfaceModel` `<A2uiSurface>` draws.
 * All processor work lives in one effect, so `<StrictMode>`'s mount, unmount and remount leave
 * exactly one live processor and a click becomes exactly one action (I3). The processor validates
 * the surface against the closed catalog a second time: what it refuses is shown as refused and
 * recorded, never drawn (INV-1).
 *
 * What a person types lives under `/draft`, in the mirror's memory: every change is remembered
 * there, and a remount draws it again. A batch from Rust reaches only `/state`.
 *
 * A redraw takes the field a person types in away and draws another in its place. Both happen in one
 * task, so no key falls between them, and `field-focus.ts` gives the focus and the caret back. While an
 * input method composes a word nothing is redrawn; the mirror's last word is drawn once it is over.
 */
import type { ReactCatalogComponent } from "@a2ui/react";
import {
  MessageProcessor,
  type ProcessableMessage,
  STRICT_VALIDATION,
  type SurfaceModel,
} from "@a2ui/web_core";
import { type RefObject, useEffect, useState } from "react";
import { flushSync } from "react-dom";
import { keeperA2uiCatalog } from "@/components/a2ui/catalog";
import { heldFocus, watchComposing } from "@/components/a2ui/field-focus";
import { keeperGraphCatalog } from "@/components/a2ui/graph-catalog";
import type { A2uiMessage } from "@/lib/ipc/gen/A2uiMessage";
import {
  type A2uiListenMeta,
  type A2uiMirror,
  draftContainerKindsOf,
  isNumericDraftRoot,
  mixedDraftContainersOf,
  prepareSurfaceDraft,
} from "@/lib/stores/a2ui-mirror";
import { A2UI_GRAPH_CATALOG_ID } from "@/lib/stores/a2ui-transport";

/** The messages a keeper surface may carry; `callRendererFunction` is not one. */
export const ALLOWED_MESSAGES = [
  "createSurface",
  "updateComponents",
  "updateDataModel",
  "deleteSurface",
];

export interface SurfaceRefusal {
  code: "CATALOG_REFUSED";
  message: string;
}

export interface SurfaceSession {
  surface: SurfaceModel<ReactCatalogComponent> | null;
  refused: SurfaceRefusal | null;
  /** The last batch drawn, for the paint log; `null` until one arrives. */
  painted: A2uiListenMeta | null;
}

const EMPTY: SurfaceSession = { surface: null, refused: null, painted: null };

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function toProcessable(messages: readonly A2uiMessage[]): ProcessableMessage[] {
  return messages as unknown as ProcessableMessage[];
}

/** A session with the mirror and surface it was drawn for. */
interface HeldSession {
  mirror: A2uiMirror;
  surfaceId: string;
  session: SurfaceSession;
}

/** The catalog a surface drawn from `catalogId` is processed with. */
export function catalogFor(catalogId: string | undefined) {
  return catalogId === A2UI_GRAPH_CATALOG_ID ? keeperGraphCatalog : keeperA2uiCatalog;
}

/** `place`: what the surface is drawn in, for as long as the session lives. */
export function useSurfaceSession(
  mirror: A2uiMirror,
  surfaceId: string,
  place?: RefObject<HTMLElement | null>,
): SurfaceSession {
  const [held, setHeld] = useState<HeldSession>(() => ({ mirror, surfaceId, session: EMPTY }));

  useEffect(() => {
    let disposed = false;
    let collecting: string[] | null = null;
    let refused: SurfaceRefusal | null = null;
    let draftSubscription: { unsubscribe: () => void } | null = null;
    let applyingHydratedDraft = false;
    let appliedDraftGen = mirror.draftGeneration?.(surfaceId) ?? 0;

    const refuse = (message: string) => {
      refused = { code: "CATALOG_REFUSED", message };
      mirror.recordError(surfaceId, "CATALOG_REFUSED", message);
    };

    const outboundListener = (message: unknown) => {
      if (disposed || !isRecord(message)) {
        return;
      }
      const action = message.action;
      if (
        isRecord(action) &&
        action.surfaceId === surfaceId &&
        typeof action.name === "string" &&
        typeof action.sourceComponentId === "string"
      ) {
        const { errors, surfaces } = mirror.store.getState();
        const sent = mirror.emitAction(surfaceId, {
          event: action.name,
          sourceComponentId: action.sourceComponentId,
          context: action.context,
        });
        const { pendingActionId = "", unheard = true } = surfaces[surfaceId] ?? {};
        const could = pendingActionId === null && !unheard;
        if (!sent && could && mirror.store.getState().errors === errors) {
          // The mirror lets it go without a word while it is not known whose the typed text in it is. The
          // person pressed all the same, and the bar says that it may not have arrived.
          mirror.recordError(
            surfaceId,
            "ACTION_FAILED",
            "a2ui.action_emit was not sent: whose the typed text is was not known",
          );
        }
        return;
      }
      const error = message.error;
      if (isRecord(error)) {
        const code = typeof error.code === "string" ? error.code : "A2UI_ERROR";
        const text = typeof error.message === "string" ? error.message : "refused";
        if (collecting !== null) {
          collecting.push(`${code}: ${text}`);
        } else {
          refuse(`${code}: ${text}`);
          publish(null);
        }
      }
    };
    const processorOf = (catalog: ReturnType<typeof catalogFor>) =>
      new MessageProcessor<ReactCatalogComponent>([catalog], undefined, {
        version: "v1.0",
        validationConfig: {
          ...STRICT_VALIDATION,
          targetVersion: "v1.0",
          allowedMessages: ALLOWED_MESSAGES,
        },
        reportErrorsOnly: true,
        unifiedOutbound: true,
        outboundListener,
      });
    const catalogNow = () => catalogFor(mirror.store.getState().surfaces[surfaceId]?.catalogId);
    let catalog = catalogNow();
    let processor = processorOf(catalog);

    /** Processes messages; answers the refusals they raised. */
    const process = (messages: readonly A2uiMessage[]): string[] => {
      const errors: string[] = [];
      collecting = errors;
      try {
        processor.processMessages(toProcessable(messages));
      } finally {
        collecting = null;
      }
      return errors;
    };

    const detachDraft = () => {
      draftSubscription?.unsubscribe();
      draftSubscription = null;
    };

    const attachDraft = () => {
      detachDraft();
      const surface = processor.getSurface(surfaceId);
      if (surface !== undefined) {
        draftSubscription = surface.dataModel.subscribe("/draft", (value) => {
          if (!disposed && !applyingHydratedDraft) {
            mirror.rememberDraft(surfaceId, value, appliedDraftGen);
          }
        });
      }
    };

    /** Draws the surface as the mirror holds it, then the person's draft over it. */
    const build = (): string[] => {
      detachDraft();
      if (catalogNow() !== catalog) {
        // A definition may move the surface to another catalog, and no message reaches the wrong one.
        processor.dispose();
        catalog = catalogNow();
        processor = processorOf(catalog);
      } else if (processor.getSurface(surfaceId) !== undefined) {
        process([{ version: "1.0", deleteSurface: { surfaceId } }]);
      }
      const errors = process(mirror.replay(surfaceId));
      const entry = mirror.store.getState().surfaces[surfaceId];
      const mixed =
        entry !== undefined ? mixedDraftContainersOf(entry.components) : new Set<string>();
      const numericRoot = entry !== undefined && isNumericDraftRoot(entry.components);
      const containerKinds =
        entry !== undefined ? draftContainerKindsOf(entry.components) : undefined;
      appliedDraftGen = mirror.draftGeneration?.(surfaceId) ?? 0;
      const draft = prepareSurfaceDraft(
        mirror.draft(surfaceId),
        mixed,
        numericRoot,
        containerKinds,
      );
      if (draft !== undefined && processor.getSurface(surfaceId) !== undefined) {
        applyingHydratedDraft = true;
        try {
          errors.push(
            ...process([
              { version: "1.0", updateDataModel: { surfaceId, path: "/draft", value: draft } },
            ]),
          );
        } finally {
          applyingHydratedDraft = false;
        }
      }
      attachDraft();
      return errors;
    };

    const settle = (errors: readonly string[], definition: boolean) => {
      const first = errors[0];
      if (first !== undefined) {
        refuse(first);
      } else if (definition) {
        refused = null;
      }
    };

    const publish = (painted: A2uiListenMeta | null) => {
      if (disposed) {
        return;
      }
      const surface = processor.getSurface(surfaceId) ?? null;
      const current = refused;
      const say = () =>
        setHeld((previous) => ({
          mirror,
          surfaceId,
          session: {
            surface,
            refused: current,
            painted:
              painted ??
              (previous.mirror === mirror && previous.surfaceId === surfaceId
                ? previous.session.painted
                : null),
          },
        }));
      const giveBack = heldFocus(place?.current ?? null, surfaceId);
      if (giveBack === null) {
        say();
        return;
      }
      flushSync(say);
      giveBack();
    };

    settle(build(), true);
    publish(null);

    /** The last batch that was not drawn yet, for a word is composed over what stands there. */
    let waits: A2uiListenMeta | null = null;
    const composing = watchComposing(place?.current ?? null, () => {
      if (disposed || waits === null) {
        return;
      }
      const meta = waits;
      waits = null;
      settle(build(), true);
      publish(meta);
    });

    const unlisten = mirror.listen(surfaceId, (messages, meta) => {
      if (disposed) {
        return;
      }
      // A definition is replaced whole (A2UI/AD-2), while the processor upserts components by id:
      // a new definition that drops a component would leave it orphaned, which strict validation
      // refuses. So any definition redraws the surface from the mirror, draft included.
      const definition = messages.some(
        (message) => "createSurface" in message || "updateComponents" in message,
      );
      const deleted = messages.some((message) => "deleteSurface" in message);
      // What waits is drawn from the mirror whole, so whatever comes meanwhile is in it.
      if (!deleted && (waits !== null || (definition && composing.now()))) {
        waits = meta;
        return;
      }
      waits = null;
      if (!definition && processor.getSurface(surfaceId) === undefined) {
        // Nothing is drawn (a catalog this keeper does not know, or a deleted surface): a /state
        // batch has nothing to reach, and handing it over would only be refused.
        publish(meta);
        return;
      }
      settle(definition ? build() : process(messages), definition);
      if (deleted) {
        attachDraft();
      }
      publish(meta);
    });

    const unlistenHydrated = mirror.onDraftHydrated(surfaceId, (hydrated) => {
      if (disposed || waits !== null || processor.getSurface(surfaceId) === undefined) {
        return;
      }
      appliedDraftGen = mirror.draftGeneration?.(surfaceId) ?? appliedDraftGen;
      const entry = mirror.store.getState().surfaces[surfaceId];
      const mixed =
        entry !== undefined ? mixedDraftContainersOf(entry.components) : new Set<string>();
      const numericRoot = entry !== undefined && isNumericDraftRoot(entry.components);
      const containerKinds =
        entry !== undefined ? draftContainerKindsOf(entry.components) : undefined;
      const nextDraft =
        prepareSurfaceDraft(hydrated, mixed, numericRoot, containerKinds) ??
        (numericRoot ? [] : {});
      applyingHydratedDraft = true;
      try {
        process([
          {
            version: "1.0",
            updateDataModel: { surfaceId, path: "/draft", value: nextDraft },
          },
        ]);
      } finally {
        applyingHydratedDraft = false;
      }
      publish(null);
    });

    return () => {
      disposed = true;
      composing.stop();
      unlisten();
      unlistenHydrated();
      detachDraft();
      processor.dispose();
    };
  }, [mirror, surfaceId, place]);

  // Retargeted and not yet redrawn: nothing of the last surface, not even for one render.
  return held.mirror === mirror && held.surfaceId === surfaceId ? held.session : EMPTY;
}
