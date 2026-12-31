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
 * A redraw takes the whole drawing away and puts another in its place. Both happen in one task, so
 * nobody sees an empty panel and no key falls between them; `field-focus.ts` gives the focus, the caret
 * and the drawing's scroll back. While an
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
import { heldFocus, keepScroll, watchComposing } from "@/components/a2ui/field-focus";
import { keeperGraphCatalog } from "@/components/a2ui/graph-catalog";
import type { A2uiMessage } from "@/lib/ipc/gen/A2uiMessage";
import { pressRefused, unsentOf } from "@/lib/stores/a2ui/unsent";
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
    // From before the first press on: it may fail once nothing of this panel is on the screen.
    unsentOf(mirror);
    let disposed = false;
    let collecting: string[] | null = null;
    let refused: SurfaceRefusal | null = null;
    let draftSubscription: { unsubscribe: () => void } | null = null;
    let applyingHydratedDraft = false;
    let appliedDraftGen = mirror.draftGeneration?.(surfaceId) ?? 0;
    const scroll = keepScroll();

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
        const sent = mirror.emitAction(surfaceId, {
          event: action.name,
          sourceComponentId: action.sourceComponentId,
          context: action.context,
        });
        // Another press is on its way, or nobody hears one: then no button could be pressed. Else the mirror let it
        // go, as while it is not known whose the typed text in it is, and the person hears of it.
        const { pendingActionId, unheard } = mirror.store.getState().surfaces[surfaceId] ?? {};
        if (!sent && pendingActionId === null && unheard === false) pressRefused(mirror, surfaceId);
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

    /** The components on the screen. While a redraw waits the mirror has others already. */
    let drawn: readonly Record<string, unknown>[] = [];
    /** `draft` as the fields on the screen are bound to it. */
    const shaped = (draft: unknown) =>
      prepareSurfaceDraft(
        draft,
        mixedDraftContainersOf(drawn),
        isNumericDraftRoot(drawn),
        draftContainerKindsOf(drawn),
      );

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
      drawn = mirror.store.getState().surfaces[surfaceId]?.components ?? [];
      appliedDraftGen = mirror.draftGeneration?.(surfaceId) ?? 0;
      const draft = shaped(mirror.draft(surfaceId));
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

    /** `redrawn`: the drawing is another one. The renderer empties its place first, and fills it a step later. */
    const publish = (painted: A2uiListenMeta | null, redrawn = false) => {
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
      let restoreScroll: (() => void) | null = null;
      if (surface === null || current !== null) {
        scroll.stop();
      } else if (redrawn) {
        restoreScroll = scroll.hold(place?.current ?? null);
      }
      if (giveBack === null && !redrawn) {
        say();
        return;
      }
      flushSync(say);
      if (disposed) {
        return;
      }
      giveBack?.();
      restoreScroll?.();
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
      publish(meta, true);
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
      publish(meta, definition);
    });

    const unlistenHydrated = mirror.onDraftHydrated(surfaceId, (hydrated) => {
      if (disposed || processor.getSurface(surfaceId) === undefined) {
        return;
      }
      // Also while a redraw waits for a word: text that was kept has come, or what stands there is another
      // person's by now. The mirror takes nothing more that is typed over a draft from before.
      appliedDraftGen = mirror.draftGeneration?.(surfaceId) ?? appliedDraftGen;
      const nextDraft = shaped(hydrated) ?? (isNumericDraftRoot(drawn) ? [] : {});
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
      scroll.stop();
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
